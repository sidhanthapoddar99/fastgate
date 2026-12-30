//! Reject filesystem changes during a native check, including changes later undone by a rename.

#[cfg(target_os = "linux")]
mod access;
mod ancestors;
mod left_out;
#[cfg(not(target_os = "linux"))]
mod portable;
#[cfg(not(target_os = "linux"))]
pub(crate) use portable::Window;
mod reads;
mod roots;
mod stood;

#[cfg(target_os = "linux")]
use access::Reader;
pub(crate) use ancestors::Ancestors;
pub use left_out::LeftOut;
use left_out::{Entry, PassedBy};
pub use reads::Reads;
pub(crate) use roots::{Roots, nearest_package};
#[cfg(target_os = "linux")]
use rustix::fd::{AsFd, OwnedFd};
#[cfg(target_os = "linux")]
use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, ResolveFlags, Stat, fstat, openat2, statat,
};
#[cfg(target_os = "linux")]
use rustix::time::{ClockId, clock_getres, clock_gettime};
#[cfg(target_os = "linux")]
use serde::{Deserialize, Serialize};
#[cfg(target_os = "linux")]
use std::collections::{BTreeSet, HashSet};
use std::ffi::OsStr;
use std::io;
#[cfg(target_os = "linux")]
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
#[cfg(target_os = "linux")]
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicBool, Ordering},
};

/// A worker starts one window. The foreground scans only after the worker's tree is retired.
#[cfg(target_os = "linux")]
#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Window {
    not_before: (i64, i64),
    threads: usize,
    reader: Reader,
    left_out: LeftOut,
    /// The physical path of the checkout, whose folders above were observed before any tool ran.
    checkout: PathBuf,
}

#[cfg(target_os = "linux")]
impl Window {
    pub(crate) fn start(checkout: &Path, threads: usize, left_out: LeftOut) -> io::Result<Self> {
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
            left_out,
            checkout: fastgate_base::path::canonical(checkout)?,
        })
    }

    /// Scans `roots`. `names` are the files outside the scan whose moved change time passed as a
    /// link that another checkout made, and `inputs` the files that the tools named, which count
    /// also in a folder the scan passes by.
    pub(crate) fn verify(
        &self,
        roots: &Roots,
        names: &[PathBuf],
        inputs: &[&Path],
    ) -> io::Result<bool> {
        let available = fastgate_base::threads::own_or_one();
        let lanes = self.threads.clamp(1, available.min(4));
        let scanner = Scanner {
            window: self,
            visited: Mutex::new(HashSet::new()),
            fifo: AtomicBool::new(false),
            excused: OnceLock::new(),
            moved: Mutex::default(),
            passed: PassedBy::default(),
        };
        let mut tasks = Vec::new();
        for tree in &roots.trees {
            tasks.push(scanner.resolve(tree, 0)?.ok_or_else(invalid)?);
        }
        for entry in &roots.entries {
            let entry = scanner.resolve(entry, 0)?.ok_or_else(invalid)?;
            let meta = at(&entry, statat(CWD, &entry, AtFlags::SYMLINK_NOFOLLOW))?;
            at(&entry, scanner.check_target(&entry, &meta))?;
            if FileType::from_raw_mode(meta.st_mode) == FileType::Fifo {
                scanner.fifo.store(true, Ordering::Relaxed);
            }
        }
        for name in names {
            scanner.resolve(name, 0)?;
            scanner.excused.get_or_init(|| name.clone());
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
        // A walk without an answer looked at only part of its folder.
        fastgate_base::parallel::ordered(&tasks, lanes, |path| scanner.walk(path))
            .into_iter()
            .try_for_each(|walked| walked.unwrap_or_else(|| Err(invalid())))?;
        scanner.named(inputs)?;
        scanner.settle()?;
        scanner.passed.finish(scanner.fifo.into_inner())
    }
}

#[cfg(target_os = "linux")]
struct Scanner<'a> {
    window: &'a Window,
    visited: Mutex<HashSet<(u64, u64)>>,
    fifo: AtomicBool,
    /// The first file whose moved change time passed as a link made elsewhere.
    excused: OnceLock<PathBuf>,
    /// The folders a path went through that changed during the check.
    moved: Mutex<BTreeSet<PathBuf>>,
    passed: PassedBy,
}

#[cfg(target_os = "linux")]
impl Scanner<'_> {
    fn check_file(&self, path: &Path, meta: &Stat) -> io::Result<()> {
        self.window.check_file(meta, || {
            self.excused.get_or_init(|| path.to_owned());
            true
        })
    }

    /// A file the scan did not find by listing its folder, so nothing else looks at that folder.
    fn check_target(&self, path: &Path, meta: &Stat) -> io::Result<()> {
        self.window
            .check_file(meta, || self.window.folder_held(path))?;
        self.check_file(path, meta)
    }

    /// Refuses an excused file when a folder on the way to any input changed too, because one
    /// install can link a file and swap a folder above it. A folder above the checkout does not
    /// count: other work changes it, and its identity was bound before any tool ran.
    fn settle(&self) -> io::Result<()> {
        let moved = self.moved.lock().map_err(|_| invalid())?;
        let above = |folder: &PathBuf| self.window.checkout.starts_with(folder);
        match self.excused.get() {
            Some(file) if !moved.iter().all(above) => at(
                file,
                Err(changed("a native input changed during the check")),
            ),
            _ => Ok(()),
        }
    }

    /// Checks `inputs` in the folders that the scan passed by.
    fn named(&self, inputs: &[&Path]) -> io::Result<()> {
        let named = self.window.left_out.named(inputs, &self.passed)?;
        for step in &named.steps {
            let meta = at(step, statat(CWD, step, AtFlags::SYMLINK_NOFOLLOW))?;
            at(step, self.check_target(step, &meta))?;
        }
        let mut todo = Vec::new();
        for input in named.inputs {
            self.link(input, &mut todo)?;
        }
        todo.iter().try_for_each(|folder| self.walk(folder))
    }

    fn walk(&self, root: &Path) -> io::Result<()> {
        let mut todo = vec![root.to_owned()];
        while let Some(path) = todo.pop() {
            self.children(&path, &mut todo)?;
        }
        Ok(())
    }

    fn children(&self, path: &Path, todo: &mut Vec<PathBuf>) -> io::Result<()> {
        let may_list = !fastgate_base::forbidden(path);
        if !may_list || !path.is_absolute() {
            return Err(invalid());
        }
        let fd = match open_directory(CWD, path) {
            // No tool of this user reads what lies in it.
            Err(why) if fastgate_base::fs::file::shut(path, &why.into()) => {
                let meta = at(path, statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW))?;
                return at(path, self.window.check(&meta));
            }
            fd => at(path, fd)?,
        };
        let first = at(path, fstat(&fd))?;
        let moved = self.window.check(&first).err();
        if !self
            .visited
            .lock()
            .map_err(|_| invalid())?
            .insert((first.st_dev, first.st_ino))
        {
            return Ok(());
        }
        let mut names = HashSet::new();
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
            let kind = FileType::from_raw_mode(meta.st_mode);
            if moved.is_some() {
                names.insert(child.clone());
            }
            let entry = Entry {
                path: &child,
                is_dir: kind == FileType::Directory,
                moved: unchanged(&meta, self.window.not_before).is_err(),
            };
            if self.window.left_out.leaves_out(entry, &self.passed) {
                continue;
            }
            let private = private(OsStr::from_bytes(name.to_bytes()));
            // A folder that is listed next is judged there, with what is in it. In a folder that
            // changed, another file can have taken a name, so no link excuses one.
            match entry.is_dir && !private {
                true => (),
                false if moved.is_some() => at(&child, self.window.check(&meta))?,
                false => at(&child, self.check_file(&child, &meta))?,
            }
            match kind {
                FileType::Directory | FileType::Symlink if private => {}
                FileType::Directory => todo.push(child),
                FileType::Symlink => self.link(&child, todo)?,
                FileType::RegularFile => {}
                FileType::Fifo => self.fifo.store(true, Ordering::Relaxed),
                _ => return Err(invalid()),
            }
        }
        let last = at(path, fstat(&fd))?;
        let accounted = || self.window.left_out.accounted(path, &names, &self.passed);
        match moved {
            None => at(path, self.window.check(&last)),
            Some(_) if times(&first) == times(&last) && accounted() => {
                let mut moved = self.moved.lock().map_err(|_| invalid())?;
                moved.insert(path.to_owned());
                Ok(())
            }
            Some(why) => at(path, Err(why)),
        }
    }

    fn link(&self, path: &Path, todo: &mut Vec<PathBuf>) -> io::Result<()> {
        let Some(target) = self.resolve(path, 0)? else {
            return Ok(());
        };
        let meta = at(&target, statat(CWD, &target, AtFlags::SYMLINK_NOFOLLOW))?;
        at(&target, self.check_target(&target, &meta))?;
        match FileType::from_raw_mode(meta.st_mode) {
            FileType::Directory => todo.push(target),
            FileType::RegularFile => {}
            FileType::Fifo => self.fifo.store(true, Ordering::Relaxed),
            _ => return Err(invalid()),
        }
        Ok(())
    }

    fn resolve(&self, path: &Path, links: usize) -> io::Result<Option<PathBuf>> {
        if !path.is_absolute() || links > 40 || fastgate_base::forbidden(path) {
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
                    let kind = FileType::from_raw_mode(meta.st_mode);
                    if kind == FileType::Directory
                        && unchanged(&meta, self.window.not_before).is_err()
                    {
                        let mut moved = self.moved.lock().map_err(|_| invalid())?;
                        moved.insert(resolved.clone());
                    }
                    if kind == FileType::Symlink {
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

#[cfg(target_os = "linux")]
fn open_directory(parent: impl AsFd, path: impl rustix::path::Arg) -> rustix::io::Result<OwnedFd> {
    openat2(
        parent,
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
        ResolveFlags::NO_SYMLINKS | ResolveFlags::NO_MAGICLINKS,
    )
}

#[cfg(target_os = "linux")]
impl Window {
    fn check(&self, meta: &Stat) -> io::Result<()> {
        unchanged(meta, self.not_before)?;
        self.reader.check(meta)
    }

    /// Whether the folder that `path` lies in did not change, so the name leads to the same file.
    fn folder_held(&self, path: &Path) -> bool {
        let folder = path
            .parent()
            .and_then(|at| statat(CWD, at, AtFlags::empty()).ok());
        folder.is_some_and(|folder| self.check(&folder).is_ok())
    }

    /// Checks an input, where a link that another checkout made to a file is no change. A package
    /// manager links one stored file into every checkout, and each link moves the file's change
    /// time while its bytes stay. So a moved change time alone passes on a regular file that has
    /// other names, when `held` says that its path still leads to the same file.
    ///
    /// Two changes to such a file slip through, because the window knows its start and no earlier
    /// state: bytes written in place during the check by a writer that then puts the old write
    /// time back, and a new mode, owner or access list that leaves the file readable. An ordinary
    /// edit moves the write time. A receipt of the inputs a check names still compares their size,
    /// mode and owner.
    fn check_file(&self, meta: &Stat, held: impl FnOnce() -> bool) -> io::Result<()> {
        let linked = FileType::from_raw_mode(meta.st_mode) == FileType::RegularFile
            && meta.st_nlink > 1
            && (meta.st_mtime, meta.st_mtime_nsec as i64) < self.not_before;
        match unchanged(meta, self.not_before) {
            Err(why) if !(linked && held()) => Err(why),
            _ => self.reader.check(meta),
        }
    }
}

/// The change time and the write time.
#[cfg(target_os = "linux")]
fn times(meta: &Stat) -> [(i64, i64); 2] {
    [
        (meta.st_ctime, meta.st_ctime_nsec as i64),
        (meta.st_mtime, meta.st_mtime_nsec as i64),
    ]
}

#[cfg(target_os = "linux")]
fn unchanged(meta: &Stat, not_before: (i64, i64)) -> io::Result<()> {
    if times(meta).iter().any(|time| *time >= not_before) {
        return Err(changed("a native input changed during the check"));
    }
    Ok(())
}

/// Whether a scan that lists a folder sees the entry `name` and goes no further, because the name
/// says that it can hold credentials. A folder `.env` is often a Python environment, and a link
/// `.env` leads to the file of another checkout. No project keeps a `.cswap`, so that one is refused.
fn private(name: &OsStr) -> bool {
    fastgate_base::forbidden(Path::new(name)) && !name.eq_ignore_ascii_case(".cswap")
}

/// Refuses a path that is not absolute, climbs to a parent or names a credential file.
pub(super) fn safe(path: &Path) -> io::Result<()> {
    if !path.is_absolute()
        || path.components().any(|part| part == Component::ParentDir)
        || fastgate_base::forbidden(path)
    {
        return Err(invalid());
    }
    Ok(())
}

fn invalid() -> io::Error {
    io::Error::other("a native input root could not be verified")
}

pub(super) fn changed(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// `result` with `path` in its error, which keeps its kind, so a change still reads as one. An
/// error that already names a path keeps it, because that one is nearer the cause.
pub(super) fn at<T>(path: &Path, result: Result<T, impl Into<io::Error>>) -> io::Result<T> {
    result.map_err(|why| {
        let why = why.into();
        if why.get_ref().is_some_and(|inner| inner.is::<At>()) {
            return why;
        }
        let path = path.to_owned();
        let kind = why.kind();
        let retry = false;
        io::Error::new(kind, At { path, why, retry })
    })
}

/// The path a scan error names, when it names one.
pub fn failed_at(why: &io::Error) -> Option<&Path> {
    let at = why.get_ref()?.downcast_ref::<At>()?;
    Some(&at.path)
}

/// Only a change of folder times with no other evidence allows a fresh check.
pub fn uncertain_folder(why: &io::Error) -> bool {
    why.get_ref()
        .and_then(|err| err.downcast_ref::<At>())
        .is_some_and(|at| at.retry)
}

#[derive(Debug)]
struct At {
    path: PathBuf,
    why: io::Error,
    retry: bool,
}

impl std::fmt::Display for At {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.why)
    }
}

impl std::error::Error for At {}

#[cfg(all(test, target_os = "linux"))]
mod tests;
