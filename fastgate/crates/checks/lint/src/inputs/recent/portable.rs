//! Filesystem change checks for native inputs on macOS and Windows. The scan leaves out what
//! `LeftOut` names, as on Linux.

use super::{Entry, LeftOut, PassedBy, Roots, at, changed, invalid, private, safe};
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
    pub(crate) fn start(_: &Path, _: usize, left_out: LeftOut) -> io::Result<Self> {
        Ok(Self {
            started: SystemTime::now(),
            left_out,
        })
    }

    pub(super) fn check(&self, meta: &Metadata) -> io::Result<()> {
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

    pub(crate) fn verify(
        &self,
        roots: &Roots,
        _: &[PathBuf],
        inputs: &[&Path],
    ) -> io::Result<bool> {
        let mut scan = Scan {
            window: self,
            seen: HashSet::new(),
            fifo: false,
            passed: PassedBy::default(),
        };
        let mut trees = roots.trees.iter().cloned().collect::<Vec<_>>();
        for entry in &roots.entries {
            scan.visit(entry, &mut trees, false)?;
        }
        while let Some(path) = trees.pop() {
            scan.tree(&path, &mut trees)?;
        }
        let named = self.left_out.named(inputs, &scan.passed)?;
        for step in &named.steps {
            at(step, step.symlink_metadata().and_then(|it| self.check(&it)))?;
        }
        for input in named.inputs {
            match scan.visit(input, &mut trees, false) {
                // The receipt holds what a tool looked for and did not find.
                Err(why) if why.kind() == io::ErrorKind::NotFound => (),
                seen => seen?,
            }
        }
        while let Some(path) = trees.pop() {
            scan.tree(&path, &mut trees)?;
        }
        scan.passed.finish(scan.fifo)
    }
}

struct Scan<'a> {
    window: &'a Window,
    seen: HashSet<FileId>,
    fifo: bool,
    passed: PassedBy,
}

impl Scan<'_> {
    fn tree(&mut self, path: &Path, trees: &mut Vec<PathBuf>) -> io::Result<()> {
        let listed = self.list(path, trees);
        at(path, listed)
    }

    fn list(&mut self, path: &Path, trees: &mut Vec<PathBuf>) -> io::Result<()> {
        let path = physical(path)?;
        let directory = match fastgate_base::fs::regular::open_input_dir(&path) {
            // No tool of this user reads what lies in it.
            Err(why) if file::shut(&path, &why) => {
                return self.window.check(&path.symlink_metadata()?);
            }
            directory => directory?,
        };
        let id = file::id_from_file(&directory)?;
        if !self.seen.insert(id) {
            return Ok(());
        }
        let first = directory.metadata()?;
        let moved = self.window.check(&first).err();
        let mut names = HashSet::new();
        for entry in path.read_dir()? {
            let entry = entry?;
            let child = entry.path();
            if moved.is_some() {
                names.insert(child.clone());
            }
            if entry.file_name() != ".git" {
                self.visit(&child, trees, true)?;
            }
        }
        if file::id_at(&path)? != id {
            return Err(changed("a native input directory changed during the check"));
        }
        let last = directory.metadata()?;
        let Some(why) = moved else {
            return self.window.check(&last);
        };
        let still =
            first.modified()? == last.modified()? && file::changed(&first) == file::changed(&last);
        let left_out = &self.window.left_out;
        match still && left_out.accounted(&path, &names, &self.passed) {
            true => Ok(()),
            false => Err(why),
        }
    }

    fn visit(&mut self, path: &Path, trees: &mut Vec<PathBuf>, listed: bool) -> io::Result<()> {
        let seen = self.see(path, trees, listed);
        at(path, seen)
    }

    fn see(&mut self, path: &Path, trees: &mut Vec<PathBuf>, listed: bool) -> io::Result<()> {
        let private = listed && path.file_name().is_some_and(private);
        if !private {
            safe(path)?;
        }
        let meta = path.symlink_metadata()?;
        let entry = Entry {
            path,
            is_dir: meta.is_dir(),
            moved: self.window.check(&meta).is_err(),
        };
        if listed && self.window.left_out.leaves_out(entry, &self.passed) {
            return Ok(());
        }
        // A folder that is listed next is judged there, with what is in it.
        if !(listed && entry.is_dir && !private) {
            self.window.check(&meta)?;
        }
        if private && (meta.is_dir() || meta.is_symlink()) {
            return Ok(());
        }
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
            self.window.check(&meta)?;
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
