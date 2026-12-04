//! Check inputs have plain directory ancestors and a regular file at the last component.

use crate::file::{self, FileId};
use std::fs::{File, Metadata, symlink_metadata};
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
        if file::is_link(&entry) || !entry.is_dir() {
            return Err(io::Error::other(
                "an ancestor is a link or is not a directory",
            ));
        }
    }
    Err(io::Error::other("expected a path within the project"))
}

/// The native filesystem root and remaining path, including a Windows volume prefix.
pub fn split_absolute(path: &Path) -> io::Result<(&Path, &Path)> {
    let root = path
        .ancestors()
        .last()
        .filter(|root| root.is_absolute())
        .ok_or_else(|| io::Error::new(ErrorKind::InvalidInput, "expected an absolute path"))?;
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    Ok((root, relative))
}

/// Inspect an absolute path without following a link in an ancestor.
pub fn absolute(path: &Path) -> io::Result<Option<Metadata>> {
    let (root, relative) = split_absolute(path)?;
    if relative.as_os_str().is_empty() {
        return symlink_metadata(root).map(Some);
    }
    metadata(root, relative)
}

/// Refuses every existing input that is a link, directory, pipe, socket, or device.
pub fn regular(root: &Path, relative: &Path) -> io::Result<bool> {
    match metadata(root, relative)? {
        Some(entry) if entry.is_file() && !file::is_link(&entry) => Ok(true),
        Some(_) => Err(io::Error::other(
            "expected a regular file without symbolic links",
        )),
        None => Ok(false),
    }
}

/// File identity, length, and available change times.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
    changed: Option<(i64, i64)>,
    mode: u32,
}

impl Identity {
    fn new(meta: &Metadata, id: FileId) -> Self {
        Self {
            device: id.device,
            inode: id.inode,
            size: meta.len(),
            modified: file::modified(meta),
            changed: file::changed(meta),
            mode: file::attributes(meta),
        }
    }

    /// Read the revision of an open handle.
    pub fn from_file(file: &File) -> io::Result<Self> {
        Ok(Self::new(&file.metadata()?, file::id_from_file(file)?))
    }

    /// Read the revision represented by the final path component.
    pub fn from_path(path: &Path, meta: &Metadata) -> io::Result<Self> {
        #[cfg(unix)]
        {
            let _ = path;
            Ok(Self::from(meta))
        }
        #[cfg(windows)]
        {
            let _ = meta;
            Self::from_file(&file::open_windows(path, false, false)?)
        }
    }
}

#[cfg(unix)]
impl From<&Metadata> for Identity {
    fn from(meta: &Metadata) -> Self {
        Self::new(meta, file::id_from_metadata(meta))
    }
}

pub fn identity(root: &Path, relative: &Path) -> io::Result<Option<Identity>> {
    match metadata(root, relative)? {
        Some(entry) if entry.is_file() && !file::is_link(&entry) => {
            Identity::from_path(&root.join(relative), &entry).map(Some)
        }
        Some(_) => Err(io::Error::other(
            "expected a regular file without symbolic links",
        )),
        None => Ok(None),
    }
}

/// Directory identity stays stable when an unrelated sibling is created or removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryIdentity(FileId);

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
                Ok(meta) if meta.is_dir() && !file::is_link(&meta) => {
                    Some(DirectoryIdentity(file::id_with_metadata(&dir, &meta)?))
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
