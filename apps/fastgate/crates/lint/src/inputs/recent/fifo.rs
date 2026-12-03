//! Verify the type of a recorded open against the native publication window.

use super::{Window, invalid, unchanged};
use rustix::fs::{CWD, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Component, Path, PathBuf},
};

/// A type observation shares the pre-launch cutoff with the final publication scan.
pub struct FifoProbe {
    not_before: (i64, i64),
    directories: HashSet<PathBuf>,
    objects: HashMap<PathBuf, bool>,
}

impl FifoProbe {
    pub(in crate::inputs) fn new(window: &Window) -> Self {
        Self {
            not_before: window.not_before,
            directories: HashSet::new(),
            objects: HashMap::new(),
        }
    }

    /// Checks a kernel-reported name without opening it for data. The whole-checkout scan
    /// checks the namespace inside `root`; other namespaces need their own ancestor checks.
    pub fn is_fifo(&mut self, root: &Path, path: &Path) -> io::Result<bool> {
        if let Some(found) = self.objects.get(path) {
            return Ok(*found);
        }
        let meta = stat(path)?;
        let kind = FileType::from_raw_mode(meta.st_mode);
        if kind == FileType::Fifo {
            return Ok(true);
        }
        unchanged(&meta, self.not_before)?;
        let scanned = path
            .strip_prefix(root)
            .is_ok_and(|relative| relative.components().all(|part| part.as_os_str() != ".git"));
        if !scanned {
            self.check_parents(path)?;
        }
        self.objects.insert(path.to_owned(), false);
        Ok(false)
    }

    fn check_parents(&mut self, path: &Path) -> io::Result<()> {
        for parent in path.ancestors().skip(1) {
            if self.directories.contains(parent) {
                break;
            }
            stat(parent)
                .and_then(|found| unchanged(&found, self.not_before))
                .map_err(|error| {
                    io::Error::new(error.kind(), format!("{}: {error}", parent.display()))
                })?;
        }
        self.directories
            .extend(path.ancestors().skip(1).map(Path::to_owned));
        Ok(())
    }
}

fn stat(path: &Path) -> io::Result<Stat> {
    if !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || fastgate_observe::forbidden(path)
    {
        return Err(invalid());
    }
    let fd = openat2(
        CWD,
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )?;
    let meta = fstat(&fd)?;
    if FileType::from_raw_mode(meta.st_mode) == FileType::Symlink {
        return Err(invalid());
    }
    Ok(meta)
}
