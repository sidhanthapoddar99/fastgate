//! Load only a crate whose compiler really started. rustc owns the hash after the
//! crate name and decides which sessions are useful. Never publish part of a copy.

use super::{CREDIT, directory};
use fastgate_base::fs::flock::{self, FileLock};
use fastgate_base::fs::tree::{DIRECTORY, WITHIN};
use rustix::fs::{self as rx, Mode, OFlags};
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

pub(super) fn folder(dir: &Path, source: &Path, name: &str) -> io::Result<PathBuf> {
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Err(io::Error::other("unknown crate name"));
    }
    let dest = dir.join(name);
    if dest.try_exists()? {
        return checked(dest);
    }
    let lock = dir.join(format!(".{name}.lock"));
    let lock = flock::open_private_lock(&lock, "invalid seed lock")?;
    // Cargo holds its build lock. Only compilers in this same build can be
    // seeding this crate, for example its library and test harness.
    let _guard = FileLock::exclusive(lock)?;
    if dest.try_exists()? {
        return checked(dest);
    }
    let file = selected(dir.parent().expect("cache entry"), &dest)?;
    let plan = Plan::for_crate(source, name)?;
    reserve(file, dir, plan.bytes)?;
    let stage = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .tempdir_in(dir)?;
    plan.copy(stage.path())?;
    rx::renameat_with(
        rx::CWD,
        stage.path(),
        rx::CWD,
        &dest,
        rx::RenameFlags::NOREPLACE,
    )?;
    checked(dest)
}

fn checked(path: PathBuf) -> io::Result<PathBuf> {
    directory(&path, true)
        .then_some(path)
        .ok_or_else(|| io::Error::other("unverified incremental folder"))
}

fn selected(root: &Path, dest: &Path) -> io::Result<File> {
    let file = flock::open_private(
        File::options().read(true).write(true),
        &root.join(CREDIT),
        "invalid copy allowance",
    )?;
    if file.metadata()?.len() > 8 {
        let mut input = &file;
        let mut counter = [0; 8];
        input.read_exact(&mut counter)?;
        let selection: std::collections::BTreeSet<PathBuf> =
            serde_json::from_reader(input.take(1024 * 1024))?;
        if !selection.contains(dest) {
            return Err(io::Error::other("the crate was left on disk"));
        }
    }
    Ok(file)
}

/// All compilers share the credit left by the measured peak and margin. A killed
/// copier spends its credit until the next claim.
fn reserve(file: File, root: &Path, bytes: u64) -> io::Result<()> {
    let space = rx::statvfs(root)?;
    let free = space.f_bavail.saturating_mul(space.f_frsize);
    let lock = FileLock::exclusive(file)?;
    let mut old = [0; 8];
    lock.file().read_exact_at(&mut old, 0)?;
    let left = u64::from_le_bytes(old);
    if bytes > left || bytes > free {
        return Err(io::Error::other("insufficient room for incremental files"));
    }
    lock.file().write_all_at(&(left - bytes).to_le_bytes(), 0)
}

struct Plan {
    base: File,
    dirs: Vec<PathBuf>,
    files: Vec<(PathBuf, u64)>,
    bytes: u64,
}

impl Plan {
    fn for_crate(source: &Path, name: &str) -> io::Result<Self> {
        let base = File::from(rx::open(source, DIRECTORY, Mode::empty())?);
        let mut plan = Self {
            base,
            dirs: vec![],
            files: vec![],
            bytes: 0,
        };
        let prefix = format!("{name}-");
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            if entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(prefix.as_bytes())
            {
                plan.add(PathBuf::from(entry.file_name()), 0)?;
            }
        }
        if plan.files.is_empty() {
            return Err(io::Error::other("no disk seed"));
        }
        Ok(plan)
    }

    fn open(&self, path: &Path, flags: OFlags) -> io::Result<File> {
        let flags = flags | OFlags::CLOEXEC;
        Ok(rx::openat2(&self.base, path, flags, Mode::empty(), WITHIN)?.into())
    }

    fn add(&mut self, path: PathBuf, depth: usize) -> io::Result<()> {
        let file = self.open(&path, OFlags::PATH)?;
        let meta = file.metadata()?;
        if meta.uid() != rustix::process::geteuid().as_raw() {
            return Err(io::Error::other("foreign seed entry"));
        }
        if meta.is_dir() && depth < 3 {
            self.dirs.push(path.clone());
            let folder = self.open(&path, DIRECTORY)?;
            for entry in rx::Dir::read_from(folder)? {
                let entry = entry?;
                let bytes = entry.file_name().to_bytes();
                if !matches!(bytes, b"." | b"..") {
                    use std::os::unix::ffi::OsStrExt;
                    self.add(path.join(std::ffi::OsStr::from_bytes(bytes)), depth + 1)?;
                }
            }
        } else if meta.is_file() {
            let amount = meta.len().div_ceil(4096).saturating_mul(4096);
            self.bytes = self.bytes.saturating_add(amount);
            self.files.push((path, meta.len()));
        } else {
            return Err(io::Error::other("unknown incremental entry"));
        }
        Ok(())
    }

    fn copy(self, stage: &Path) -> io::Result<()> {
        for path in &self.dirs {
            fs::create_dir(stage.join(path))?;
        }
        for (path, length) in &self.files {
            let mut input = self.open(path, OFlags::RDONLY | OFlags::NONBLOCK)?;
            let mut out = File::create_new(stage.join(path))?;
            if input.metadata()?.len() != *length || io::copy(&mut input, &mut out)? != *length {
                return Err(io::Error::other("disk seed changed during copy"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_crates_that_fit_the_shared_copy_allowance_are_published() {
        let cache = tempfile::tempdir_in("/dev/shm").unwrap();
        let source = tempfile::tempdir().unwrap();
        let dir = cache.path().join("workspace");
        fs::create_dir(&dir).unwrap();
        for name in ["a", "b"] {
            let session = source.path().join(format!("{name}-123/s-456"));
            fs::create_dir_all(&session).unwrap();
            fs::write(session.join("work.o"), b"contents").unwrap();
        }
        super::super::begin(cache.path(), 8192, None).unwrap();
        let load = |name| folder(&dir, source.path(), name);
        let loaded = load("a").expect("room for the first crate");
        assert_eq!(
            fs::read(loaded.join("a-123/s-456/work.o")).unwrap(),
            b"contents"
        );
        assert_eq!(load("a").unwrap(), loaded);
        assert!(load("b").is_err());
        assert!(!dir.join("b").exists());
        super::super::begin(cache.path(), 8192, None).unwrap();
        std::os::unix::fs::symlink(&loaded, source.path().join("b-123/foreign")).unwrap();
        assert!(load("b").is_err());
        assert!(!dir.join("b").exists());
    }
}
