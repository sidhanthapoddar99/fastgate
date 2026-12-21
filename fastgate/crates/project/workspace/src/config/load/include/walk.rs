//! A glob's directory walk and the directory state it observed.

use fastgate_base::fs::file::{self, FileId};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, FileType};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Walk {
    pub paths: Vec<PathBuf>,
    pub links: Vec<PathBuf>,
    directories: BTreeMap<PathBuf, Directory>,
}

impl Walk {
    /// Every file under the folder, at most `depth` levels down. A missing base is empty.
    pub(super) fn visit(
        &mut self,
        dir: &Path,
        depth: usize,
        deadline: Option<Instant>,
    ) -> Result<(), (PathBuf, io::Error)> {
        if depth == 0 {
            return Ok(());
        }
        check_deadline(deadline).map_err(|e| (dir.to_path_buf(), e))?;
        let before = revision(dir);
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let state = if before == Revision::Missing && revision(dir) == before {
                    Directory::Missing
                } else {
                    Directory::Unverified
                };
                self.directories.insert(dir.to_owned(), state);
                return Ok(());
            }
            Err(error) => return Err((dir.to_path_buf(), error)),
        };
        let mut listing = BTreeMap::new();
        for entry in entries {
            check_deadline(deadline).map_err(|e| (dir.to_path_buf(), e))?;
            let entry = entry.map_err(|e| (dir.to_path_buf(), e))?;
            let path = entry.path();
            let kind = entry.file_type().map_err(|e| (path.clone(), e))?;
            listing.insert(entry.file_name(), kind);
            if kind.is_dir() {
                self.visit(&path, depth - 1, deadline)?;
            } else if kind.is_symlink() && path.is_dir() {
                self.links.push(path);
            } else {
                self.paths.push(path);
            }
        }
        let state = match before {
            Revision::Present(stamp) if revision(dir) == before => {
                Directory::Listed(stamp, listing)
            }
            _ => Directory::Unverified,
        };
        self.directories.insert(dir.to_owned(), state);
        Ok(())
    }

    /// Check the listing already observed by the resource glob, including unmatched entries.
    pub(super) fn invalid_resource_entry(&self, scripts: &Path) -> Option<PathBuf> {
        if let Some(link) = self.links.first() {
            return Some(link.clone());
        }
        self.directories.iter().find_map(|(dir, state)| {
            let Directory::Listed(_, files) = state else {
                return None;
            };
            files.iter().find_map(|(name, kind)| {
                let path = Path::new(name);
                let helper = dir.starts_with(scripts);
                let private =
                    helper && (fastgate_base::forbidden(path) || path == Path::new(".git"));
                (private
                    || !kind.is_dir()
                        && (!kind.is_file()
                            || (!helper && path.extension().is_none_or(|ext| ext != "yaml"))))
                .then(|| dir.join(name))
            })
        })
    }

    pub(super) fn verified(&self) -> bool {
        self.directories
            .values()
            .all(|dir| !matches!(dir, Directory::Unverified))
    }
}

pub(super) fn check_deadline(deadline: Option<Instant>) -> io::Result<()> {
    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Directory {
    Missing,
    Listed(Stamp, BTreeMap<OsString, FileType>),
    Unverified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    id: FileId,
    size: u64,
    changed: (i64, i64),
}

#[derive(PartialEq, Eq)]
enum Revision {
    Missing,
    Present(Stamp),
    Unverified,
}

fn revision(path: &Path) -> Revision {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => match file::id_with_metadata(path, &meta) {
            Ok(id) => Revision::Present(Stamp {
                id,
                size: meta.len(),
                changed: file::changed(&meta).unwrap_or_else(|| file::modified(&meta)),
            }),
            Err(_) => Revision::Unverified,
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Revision::Missing,
        _ => Revision::Unverified,
    }
}
