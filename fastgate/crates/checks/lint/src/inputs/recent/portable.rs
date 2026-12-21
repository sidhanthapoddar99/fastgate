//! Filesystem change checks for native inputs on macOS and Windows. The scan leaves out what
//! `LeftOut` names, as on Linux.

use super::{LeftOut, Roots, at, changed, invalid, safe};
use fastgate_base::fs::file::{self, FileId};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::Metadata;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Window {
    started: SystemTime,
    left_out: LeftOut,
}

impl Window {
    pub(crate) fn start(_: usize, left_out: LeftOut) -> io::Result<Self> {
        Ok(Self {
            started: SystemTime::now(),
            left_out,
        })
    }

    fn check(&self, meta: &Metadata) -> io::Result<()> {
        let written = meta.modified()?;
        let changed_time = file::changed(meta)
            .and_then(|(seconds, nanos)| {
                let seconds = u64::try_from(seconds).ok()?;
                let nanos = u32::try_from(nanos).ok()?;
                UNIX_EPOCH.checked_add(std::time::Duration::new(seconds, nanos))
            })
            .unwrap_or(written);
        if written >= self.started || changed_time >= self.started {
            return Err(changed("a native input changed during the check"));
        }
        Ok(())
    }

    /// Checks what `path` leads to, where a link another checkout made is no change. A package
    /// manager links one stored file into every checkout, and each link moves the file's change
    /// time while its bytes stay. So a moved change time alone passes on a regular file that has
    /// other names, when the folder that holds `path` did not change either: a folder that did not
    /// change still leads to the same file.
    ///
    /// Two changes to such a file slip through, because the window knows its start and no earlier
    /// state: bytes written in place during the check by a writer that then puts the old write
    /// time back, and a new mode or owner. An ordinary edit moves the write time. A receipt of the
    /// inputs a check names still compares their size and mode.
    pub(super) fn check_at(&self, path: &Path, meta: &Metadata) -> io::Result<()> {
        let checked = self.check(meta);
        if checked.is_ok() || !file::has_other_names(meta) || meta.modified()? >= self.started {
            return checked;
        }
        let folder = path.parent().ok_or_else(invalid)?;
        self.check(&folder.metadata()?).or(checked)
    }

    pub(crate) fn verify(&self, roots: &Roots) -> io::Result<bool> {
        let mut scan = Scan {
            window: self,
            seen: HashSet::new(),
            fifo: false,
        };
        let mut trees = roots.trees.iter().cloned().collect::<Vec<_>>();
        for entry in &roots.entries {
            scan.visit(entry, &mut trees, false)?;
        }
        while let Some(path) = trees.pop() {
            scan.tree(&path, &mut trees)?;
        }
        Ok(scan.fifo)
    }
}

struct Scan<'a> {
    window: &'a Window,
    seen: HashSet<FileId>,
    fifo: bool,
}

impl Scan<'_> {
    fn tree(&mut self, path: &Path, trees: &mut Vec<PathBuf>) -> io::Result<()> {
        let listed = self.list(path, trees);
        at(path, listed)
    }

    fn list(&mut self, path: &Path, trees: &mut Vec<PathBuf>) -> io::Result<()> {
        let path = physical(path)?;
        let directory = fastgate_base::fs::regular::open_input_dir(&path)?;
        let id = file::id_from_file(&directory)?;
        if !self.seen.insert(id) {
            return Ok(());
        }
        self.window.check(&directory.metadata()?)?;
        for entry in path.read_dir()? {
            let entry = entry?;
            let child = entry.path();
            if entry.file_name() != ".git" {
                self.visit(&child, trees, true)?;
            }
        }
        if file::id_at(&path)? != id {
            return Err(changed("a native input directory changed during the check"));
        }
        self.window.check(&directory.metadata()?)
    }

    fn visit(&mut self, path: &Path, trees: &mut Vec<PathBuf>, listed: bool) -> io::Result<()> {
        let seen = self.see(path, trees, listed);
        at(path, seen)
    }

    fn see(&mut self, path: &Path, trees: &mut Vec<PathBuf>, listed: bool) -> io::Result<()> {
        safe(path)?;
        let meta = path.symlink_metadata()?;
        if listed && self.window.left_out.leaves_out(path, meta.is_dir()) {
            return Ok(());
        }
        self.window.check_at(path, &meta)?;
        let (path, meta) = if meta.is_symlink() {
            let original = file::id_with_metadata(path, &meta)?;
            let target = match physical(path) {
                Ok(target) => target,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            };
            if file::id_at(path)? != original {
                return Err(changed("a native input link changed during the check"));
            }
            let meta = target.symlink_metadata()?;
            self.window.check_at(&target, &meta)?;
            (target, meta)
        } else {
            (path.to_owned(), meta)
        };
        if meta.is_dir() {
            trees.push(path);
        } else if !meta.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                if meta.file_type().is_fifo() {
                    self.fifo = true;
                    return Ok(());
                }
            }
            return Err(invalid());
        }
        Ok(())
    }
}

fn physical(path: &Path) -> io::Result<PathBuf> {
    safe(path)?;
    let physical = fastgate_base::path::canonical(path)?;
    safe(&physical)?;
    Ok(physical)
}
