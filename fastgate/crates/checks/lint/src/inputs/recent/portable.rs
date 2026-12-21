//! Filesystem change checks for native inputs on macOS and Windows. The scan leaves out what
//! `LeftOut` names, as on Linux.

use super::{LeftOut, Roots, Trees, at, changed, invalid, safe};
use fastgate_base::fs::file::{self, FileId};
use fastgate_base::fs::regular;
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

    /// Checks the input at `path`, where a link that another checkout made is no change. `held`
    /// says whether the path still leads to the same file, and only a moved change time asks it.
    pub(super) fn check_at(
        &self,
        path: &Path,
        meta: &Metadata,
        held: impl FnOnce() -> bool,
    ) -> io::Result<()> {
        let checked = self.check(meta);
        if checked.is_ok() || !file::has_other_names(meta) || meta.modified()? >= self.started {
            return checked;
        }
        if !held() {
            return checked;
        }
        // The change time can also move with the mode, so the file must still be readable, and the
        // file that opens must be the one the check looked at.
        let open = match regular::open(path) {
            Ok(Some(open)) => open,
            Err(regular::Refused::Failed(why)) => return Err(why),
            Ok(None) | Err(_) => return checked,
        };
        let now = open.metadata()?;
        let same = file::id_from_file(&open)? == file::id_with_metadata(path, meta)?
            && file::modified(&now) == file::modified(meta)
            && now.len() == meta.len()
            && file::has_other_names(&now);
        if same { Ok(()) } else { checked }
    }

    /// Whether nothing about `meta` moved since the window started.
    pub(super) fn still(&self, meta: &Metadata) -> bool {
        self.check(meta).is_ok()
    }

    pub(crate) fn verify(&self, roots: &Roots, trees: &Trees<'_>) -> io::Result<bool> {
        let mut scan = Scan {
            window: self,
            held: trees,
            seen: HashSet::new(),
            fifo: false,
        };
        let mut todo = roots.trees.iter().cloned().collect::<Vec<_>>();
        for entry in &roots.entries {
            scan.visit(entry, &mut todo, false)?;
        }
        while let Some(path) = todo.pop() {
            scan.tree(&path, &mut todo)?;
        }
        Ok(scan.fifo)
    }
}

struct Scan<'a> {
    window: &'a Window,
    held: &'a Trees<'a>,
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
        self.window
            .check_at(path, &meta, || self.held.lead(path, None, self.window))?;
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
            let held = || self.held.lead(path, Some(&target), self.window);
            self.window.check_at(&target, &meta, held)?;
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_link_made_elsewhere_is_no_change_and_an_edit_or_a_closed_file_is() {
        let dir = tempfile::tempdir().unwrap();
        let root = fastgate_base::path::canonical(dir.path()).unwrap();
        let project = root.join("project");
        let input = project.join("index.d.ts");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(&input, "one").unwrap();
        // The clock and the file stamps can differ by a tick.
        std::thread::sleep(std::time::Duration::from_millis(50));
        let window = Window::start(1, LeftOut::default()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let mut roots = Roots::default();
        roots.tree(project);
        let verify = || window.verify(&roots, &Trees::of(&roots));
        std::fs::hard_link(&input, root.join("copy")).unwrap();
        assert!(window.check(&input.metadata().unwrap()).is_err());
        verify().unwrap();

        // A name that another file takes before the open is not excused, and a pipe there does not
        // hold the check up.
        let meta = input.metadata().unwrap();
        let aside = root.join("aside");
        for put in [
            (|at| std::fs::write(at, "two").unwrap()) as fn(&Path),
            |at| {
                let status = std::process::Command::new("mkfifo").arg(at).status();
                assert!(status.unwrap().success());
            },
        ] {
            let swapped = window.check_at(&input, &meta, || {
                std::fs::rename(&input, &aside).unwrap();
                put(&input);
                true
            });
            assert!(swapped.is_err());
            std::fs::rename(&aside, &input).unwrap();
        }
        verify().unwrap_err();

        use std::os::unix::fs::PermissionsExt;
        let mode = |mode| std::fs::set_permissions(&input, PermissionsExt::from_mode(mode));
        mode(0o000).unwrap();
        if std::fs::File::open(&input).is_err() {
            assert!(verify().is_err(), "a file the check can no longer read");
        }
        mode(0o600).unwrap();
        std::fs::write(&input, "two").unwrap();
        assert!(verify().is_err(), "an edit in place");
    }
}
