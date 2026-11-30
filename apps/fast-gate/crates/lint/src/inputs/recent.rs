//! Reject filesystem changes during a native check, including changes later undone by a rename.

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat,
};
use rustix::time::{ClockId, clock_getres, clock_gettime};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

#[derive(Debug, Default, Deserialize, Serialize)]
pub(crate) struct Roots {
    trees: BTreeSet<PathBuf>,
    entries: BTreeSet<PathBuf>,
}

impl Roots {
    pub(crate) fn tree(&mut self, path: PathBuf) {
        self.trees.insert(path);
    }

    pub(crate) fn entry(&mut self, path: PathBuf) {
        self.entries.insert(path);
    }

    pub(crate) fn dependency(&mut self, project: &Path, file: &Path) -> io::Result<()> {
        if file.starts_with(project) {
            return Ok(());
        }
        let namespace = file
            .ancestors()
            .find(|path| path.file_name().is_some_and(|name| name == "node_modules"));
        let root = match namespace {
            Some(root) => root,
            None => nearest_package(file)?
                .or_else(|| file.parent())
                .ok_or_else(invalid)?,
        };
        self.tree(root.to_owned());
        Ok(())
    }

    pub(crate) fn add(&mut self, other: Self) {
        self.trees.extend(other.trees);
        self.entries.extend(other.entries);
    }
}

/// A linked package or a custom type root can resolve outside the node_modules namespace.
pub(crate) fn nearest_package(entry: &Path) -> io::Result<Option<&Path>> {
    for dir in entry.ancestors().skip(1) {
        match dir.join("package.json").metadata() {
            Ok(meta) if meta.is_file() => return Ok(Some(dir)),
            Ok(_) => return Err(invalid()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

/// A worker starts one window. The foreground scans only after the worker's tree is retired.
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Window {
    not_before: (i64, i64),
    threads: usize,
}

impl Window {
    pub(crate) fn start(threads: usize) -> Self {
        let clock = ClockId::RealtimeCoarse;
        let now = clock_gettime(clock);
        let tick = clock_getres(clock);
        let nanos = now.tv_nsec - tick.tv_nsec;
        Self {
            not_before: (
                now.tv_sec - tick.tv_sec + nanos.div_euclid(1_000_000_000),
                nanos.rem_euclid(1_000_000_000),
            ),
            threads,
        }
    }

    pub(crate) fn verify(&self, roots: &Roots) -> io::Result<()> {
        let available = std::thread::available_parallelism().map_or(1, usize::from);
        let lanes = self.threads.clamp(1, available.min(4));
        let scanner = Scanner {
            threshold: self.not_before,
            visited: Mutex::new(HashSet::new()),
        };
        let mut tasks = Vec::new();
        for tree in &roots.trees {
            tasks.push(scanner.resolve(tree, 0)?.ok_or_else(invalid)?);
        }
        for entry in &roots.entries {
            let entry = scanner.resolve(entry, 0)?.ok_or_else(invalid)?;
            scanner.stamp(&statat(CWD, entry, AtFlags::SYMLINK_NOFOLLOW)?)?;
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
        fast_gate_findings::pool::each(&tasks, lanes, |path| scanner.walk(path))
            .into_iter()
            .collect()
    }
}

struct Scanner {
    threshold: (i64, i64),
    visited: Mutex<HashSet<(u64, u64)>>,
}

impl Scanner {
    fn walk(&self, root: &Path) -> io::Result<()> {
        let mut todo = vec![root.to_owned()];
        while let Some(path) = todo.pop() {
            self.children(&path, &mut todo)?;
        }
        Ok(())
    }

    fn children(&self, path: &Path, todo: &mut Vec<PathBuf>) -> io::Result<()> {
        let may_list = !fast_gate_observe::forbidden(path);
        if !may_list || !path.is_absolute() {
            return Err(invalid());
        }
        let fd = openat2(
            CWD,
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
        )?;
        let meta = fstat(&fd)?;
        self.stamp(&meta)?;
        if !self
            .visited
            .lock()
            .map_err(|_| invalid())?
            .insert((meta.st_dev, meta.st_ino))
        {
            return Ok(());
        }
        for entry in Dir::read_from(&fd)? {
            let entry = entry?;
            let name = entry.file_name();
            if matches!(name.to_bytes(), b"." | b".." | b".git") {
                continue;
            }
            if name.to_bytes() == b".cswap" {
                return Err(invalid());
            }
            let child = path.join(OsStr::from_bytes(name.to_bytes()));
            let meta = statat(&fd, name, AtFlags::SYMLINK_NOFOLLOW)?;
            self.stamp(&meta)?;
            match FileType::from_raw_mode(meta.st_mode) {
                FileType::Directory => todo.push(child),
                FileType::Symlink => self.link(&child, todo)?,
                FileType::RegularFile => {}
                _ => return Err(invalid()),
            }
        }
        self.stamp(&fstat(&fd)?)
    }

    fn link(&self, path: &Path, todo: &mut Vec<PathBuf>) -> io::Result<()> {
        let Some(target) = self.resolve(path, 0)? else {
            return Ok(());
        };
        let meta = statat(CWD, &target, AtFlags::SYMLINK_NOFOLLOW)?;
        self.stamp(&meta)?;
        match FileType::from_raw_mode(meta.st_mode) {
            FileType::Directory => todo.push(target),
            FileType::RegularFile => {}
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn resolve(&self, path: &Path, links: usize) -> io::Result<Option<PathBuf>> {
        if !path.is_absolute() || links > 40 || fast_gate_observe::forbidden(path) {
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
                        Err(rustix::io::Errno::NOENT) => {
                            resolved.pop();
                            self.stamp(&statat(CWD, &resolved, AtFlags::SYMLINK_NOFOLLOW)?)?;
                            return Ok(None);
                        }
                        Err(error) => return Err(error.into()),
                    };
                    if FileType::from_raw_mode(meta.st_mode) == FileType::Symlink {
                        self.stamp(&meta)?;
                        let target = resolved.read_link()?;
                        let now = statat(CWD, &resolved, AtFlags::SYMLINK_NOFOLLOW)?;
                        self.stamp(&now)?;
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

    fn stamp(&self, meta: &Stat) -> io::Result<()> {
        if (meta.st_ctime, meta.st_ctime_nsec as i64) >= self.threshold
            || (meta.st_mtime, meta.st_mtime_nsec as i64) >= self.threshold
        {
            return Err(io::Error::other("a native input changed during the check"));
        }
        Ok(())
    }
}

fn invalid() -> io::Error {
    io::Error::other("a native input root could not be verified")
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
        };
        window.verify(&roots).unwrap();
        roots.tree(link);
        assert!(window.verify(&roots).is_err());
    }

    #[test]
    fn a_temporary_creation_beside_a_dangling_link_changes_the_namespace() {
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
        let window = Window {
            not_before: threshold,
            threads: 2,
        };
        assert!(window.verify(&roots).is_err());
    }
}
