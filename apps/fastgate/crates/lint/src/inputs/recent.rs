//! Reject filesystem changes during a native check, including changes later undone by a rename.

mod access;
mod ancestors;
mod fifo;
mod memory;
mod roots;

use access::Reader;
pub(crate) use ancestors::Ancestors;
pub use fifo::FifoProbe;
pub(crate) use roots::{Roots, nearest_package};
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat,
};
use rustix::time::{ClockId, clock_getres, clock_gettime};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

/// A worker starts one window. The foreground scans only after the worker's tree is retired.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Window {
    not_before: (i64, i64),
    threads: usize,
    reader: Reader,
}

impl Window {
    pub(crate) fn start(threads: usize) -> io::Result<Self> {
        let clock = ClockId::RealtimeCoarse;
        let now = clock_gettime(clock);
        let tick = clock_getres(clock);
        let nanos = now.tv_nsec - tick.tv_nsec;
        Ok(Self {
            not_before: (
                now.tv_sec - tick.tv_sec + nanos.div_euclid(1_000_000_000),
                nanos.rem_euclid(1_000_000_000),
            ),
            threads,
            reader: Reader::current()?,
        })
    }

    pub(crate) fn verify(&self, roots: &Roots) -> io::Result<bool> {
        let available = std::thread::available_parallelism().map_or(1, usize::from);
        let lanes = self.threads.clamp(1, available.min(4));
        let scanner = Scanner {
            window: self,
            visited: Mutex::new(HashSet::new()),
            fifo: AtomicBool::new(false),
        };
        let mut tasks = Vec::new();
        for tree in &roots.trees {
            tasks.push(scanner.resolve(tree, 0)?.ok_or_else(invalid)?);
        }
        for entry in &roots.entries {
            let entry = scanner.resolve(entry, 0)?.ok_or_else(invalid)?;
            let meta = at(&entry, statat(CWD, &entry, AtFlags::SYMLINK_NOFOLLOW))?;
            at(&entry, self.check(&meta))?;
            if FileType::from_raw_mode(meta.st_mode) == FileType::Fifo {
                scanner.fifo.store(true, Ordering::Relaxed);
            }
        }
        // Open the first few levels once so a large project or package can occupy several lanes.
        for _ in 0..3 {
            let mut next = Vec::new();
            for task in tasks {
                scanner.children(&task, &mut next)?;
            }
            tasks = next;
            if tasks.len() >= lanes * 16 {
                break;
            }
        }
        fastgate_findings::pool::each(&tasks, lanes, |path| scanner.walk(path))
            .into_iter()
            .collect::<io::Result<()>>()?;
        Ok(scanner.fifo.into_inner())
    }
}

struct Scanner<'a> {
    window: &'a Window,
    visited: Mutex<HashSet<(u64, u64)>>,
    fifo: AtomicBool,
}

impl Scanner<'_> {
    fn walk(&self, root: &Path) -> io::Result<()> {
        let mut todo = vec![root.to_owned()];
        while let Some(path) = todo.pop() {
            self.children(&path, &mut todo)?;
        }
        Ok(())
    }

    fn children(&self, path: &Path, todo: &mut Vec<PathBuf>) -> io::Result<()> {
        let may_list = !fastgate_observe::forbidden(path);
        if !may_list || !path.is_absolute() {
            return Err(invalid());
        }
        let fd = at(
            path,
            openat2(
                CWD,
                path,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
                ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
            ),
        )?;
        let meta = at(path, fstat(&fd))?;
        at(path, self.window.check(&meta))?;
        if !self
            .visited
            .lock()
            .map_err(|_| invalid())?
            .insert((meta.st_dev, meta.st_ino))
        {
            return Ok(());
        }
        for entry in at(path, Dir::read_from(&fd))? {
            let entry = at(path, entry)?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b".." | b".git") {
                continue;
            }
            if name.to_bytes() == b".cswap" {
                return Err(invalid());
            }
            let child = path.join(OsStr::from_bytes(name.to_bytes()));
            let meta = at(&child, statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW))?;
            at(&child, self.window.check(&meta))?;
            match FileType::from_raw_mode(meta.st_mode) {
                FileType::Directory => todo.push(child),
                FileType::Symlink => self.link(&child, todo)?,
                FileType::RegularFile => {}
                FileType::Fifo => self.fifo.store(true, Ordering::Relaxed),
                _ => return Err(invalid()),
            }
        }
        at(path, self.window.check(&at(path, fstat(&fd))?))
    }

    fn link(&self, path: &Path, todo: &mut Vec<PathBuf>) -> io::Result<()> {
        let Some(target) = self.resolve(path, 0)? else {
            return Ok(());
        };
        let meta = at(&target, statat(CWD, &target, AtFlags::SYMLINK_NOFOLLOW))?;
        at(&target, self.window.check(&meta))?;
        match FileType::from_raw_mode(meta.st_mode) {
            FileType::Directory => todo.push(target),
            FileType::RegularFile => {}
            FileType::Fifo => self.fifo.store(true, Ordering::Relaxed),
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn resolve(&self, path: &Path, links: usize) -> io::Result<Option<PathBuf>> {
        if !path.is_absolute() || links > 40 || fastgate_observe::forbidden(path) {
            return Err(invalid());
        }
        let mut resolved = PathBuf::from("/");
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir => (),
                Component::ParentDir => {
                    resolved.pop();
                }
                Component::Normal(name) => {
                    resolved.push(name);
                    let meta = match statat(CWD, &resolved, AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(meta) => meta,
                        Err(rustix::io::Errno::NOENT) => return Ok(None),
                        Err(error) => return Err(error.into()),
                    };
                    if FileType::from_raw_mode(meta.st_mode) == FileType::Symlink {
                        self.window.check(&meta)?;
                        let target = resolved.read_link()?;
                        let now = statat(CWD, &resolved, AtFlags::SYMLINK_NOFOLLOW)?;
                        self.window.check(&now)?;
                        if (meta.st_dev, meta.st_ino) != (now.st_dev, now.st_ino) {
                            return Err(invalid());
                        }
                        resolved.pop();
                        let Some(target) = self.resolve(&resolved.join(target), links + 1)? else {
                            return Ok(None);
                        };
                        resolved = target;
                    }
                }
                _ => return Err(invalid()),
            }
        }
        Ok(Some(resolved))
    }
}

impl Window {
    fn check(&self, meta: &Stat) -> io::Result<()> {
        unchanged(meta, self.not_before)?;
        self.reader.check(meta)
    }
}

fn unchanged(meta: &Stat, not_before: (i64, i64)) -> io::Result<()> {
    if (meta.st_ctime, meta.st_ctime_nsec as i64) >= not_before
        || (meta.st_mtime, meta.st_mtime_nsec as i64) >= not_before
    {
        return Err(changed("a native input changed during the check"));
    }
    Ok(())
}

fn invalid() -> io::Error {
    io::Error::other("a native input root could not be verified")
}

pub(super) fn changed(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn at<T>(path: &Path, result: Result<T, impl Into<io::Error>>) -> io::Result<T> {
    result.map_err(|why| {
        let why = why.into();
        io::Error::new(why.kind(), format!("{}: {why}", path.display()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stable_dangling_link_supplies_no_input_but_a_missing_root_is_an_error() {
        let project = tempfile::tempdir().unwrap();
        let link = project.path().join("linked");
        std::os::unix::fs::symlink("missing", &link).unwrap();
        let mut roots = Roots::default();
        roots.tree(project.path().to_owned());
        let window = Window {
            not_before: (i64::MAX, 0),
            threads: 2,
            reader: Reader::current().unwrap(),
        };
        window.verify(&roots).unwrap();
        roots.tree(link);
        assert!(window.verify(&roots).is_err());
    }

    #[test]
    fn a_temporary_creation_beside_a_dangling_link_changes_its_scanned_namespace() {
        let project = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("missing");
        std::os::unix::fs::symlink(&target, project.path().join("linked")).unwrap();
        // The rest of the fixture must be older than the change being detected.
        let clock = ClockId::RealtimeCoarse;
        let old = clock_gettime(clock);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let threshold = loop {
            let now = clock_gettime(clock);
            if (now.tv_sec, now.tv_nsec) > (old.tv_sec, old.tv_nsec) {
                break (now.tv_sec, now.tv_nsec);
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the kernel clock stalled"
            );
            std::thread::yield_now();
        };
        std::fs::write(&target, "").unwrap();
        std::fs::remove_file(&target).unwrap();
        let mut roots = Roots::default();
        roots.tree(project.path().to_owned());
        roots.tree(outside.path().to_owned());
        let window = Window {
            not_before: threshold,
            threads: 2,
            reader: Reader::current().unwrap(),
        };
        assert!(window.verify(&roots).is_err());
    }
}
