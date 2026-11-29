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
