//! Let rustc read its last complete disk session and create its next session in
//! RAM. Cargo already holds the disk build lock. Never link a writable parent.

use super::{CREDIT, directory};
use fastgate_base::fs::flock::{self, FileLock};
use fastgate_base::fs::tree::{DIRECTORY, WITHIN};
use rustix::fs::{self as rx, Mode, OFlags};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::symlink;
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub(super) fn folder(
    dir: &Path,
    source: &Path,
    name: &str,
    units: Option<&BTreeSet<PathBuf>>,
) -> io::Result<PathBuf> {
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return Err(io::Error::other("unknown crate name"));
    }
    let dest = dir.join(name);
    if dest.try_exists()? && lost(&dest).is_ok_and(|lost| lost.is_empty()) {
        return checked(dest);
    }
    let lock = dir.join(format!(".{name}.lock"));
    let lock = flock::open_private_lock(&lock, "invalid seed lock")?;
    // Cargo holds its build lock. Only compilers in this same build can be
    // seeding this crate, for example its library and test harness.
    let _guard = FileLock::exclusive(lock)?;
    if dest.try_exists()? {
        for unit in lost(&dest)? {
            renew((dir, source), &dest, &unit)?;
        }
        return checked(dest);
    }
    let file = selected(dir.parent().expect("cache entry"), &dest)?;
    let plan = Plan::for_crate(source, name, units)?;
    reserve(file, dir, plan.bytes)?;
    let stage = tempfile::Builder::new()
        .prefix(&format!(".{name}."))
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(dir)?;
    plan.link(source, stage.path())?;
    rx::renameat_with(
        rx::CWD,
        stage.path(),
        rx::CWD,
        &dest,
        rx::RenameFlags::NOREPLACE,
    )?;
    checked(dest)
}

/// The units below `dest` with a link to a disk session that is gone. A compile that failed leaves
/// its link, and the next build on disk replaces the session. rustc would stop at such a link.
fn lost(dest: &Path) -> io::Result<Vec<PathBuf>> {
    let mut lost = Vec::new();
    for unit in fs::read_dir(dest)? {
        let unit = unit?;
        for session in fs::read_dir(unit.path())? {
            // A compiler of the same crate that ends now removes its own link, which is no loss.
            if let Ok(target) = fs::read_link(session?.path())
                && !target.try_exists()?
            {
                lost.push(unit.file_name().into());
                break;
            }
        }
    }
    Ok(lost)
}

/// Links `unit` to the sessions that the disk has now. Without any, rustc compiles from the start.
fn renew((dir, source): (&Path, &Path), dest: &Path, unit: &Path) -> io::Result<()> {
    let stage = tempfile::tempdir_in(dir)?;
    let there = source.join(unit).try_exists()?;
    if there {
        let mut plan = Plan::at(source)?;
        plan.add(unit.to_owned(), 0)?;
        plan.link(source, stage.path())?;
    }
    fs::remove_dir_all(dest.join(unit))?;
    if there {
        fs::rename(stage.path().join(unit), dest.join(unit))?;
    }
    Ok(())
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
/// compiler spends its credit until the next claim.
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
    locks: Vec<PathBuf>,
    bytes: u64,
}

impl Plan {
    fn at(source: &Path) -> io::Result<Self> {
        Ok(Self {
            base: File::from(rx::open(source, DIRECTORY, Mode::empty())?),
            dirs: vec![],
            locks: vec![],
            bytes: 0,
        })
    }

    fn for_crate(source: &Path, name: &str, units: Option<&BTreeSet<PathBuf>>) -> io::Result<Self> {
        let mut plan = Self::at(source)?;
        let prefix = format!("{name}-");
        for entry in fs::read_dir(source)? {
            let entry = entry?;
            if units.is_none_or(|mine| mine.contains(Path::new(&entry.file_name())))
                && entry
                    .file_name()
                    .as_encoded_bytes()
                    .starts_with(prefix.as_bytes())
            {
                plan.add(PathBuf::from(entry.file_name()), 0)?;
            }
        }
        if plan.bytes == 0 {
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
        if meta.is_dir() && depth < 2 {
            if depth == 1 && !complete(&path) {
                return Err(io::Error::other("unrecognized rustc session"));
            }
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
        } else if meta.is_file() && depth == 2 {
            let amount = meta.len().div_ceil(4096).saturating_mul(4096);
            self.bytes = self.bytes.saturating_add(amount);
        } else if meta.is_file() && depth == 1 && path.extension().is_some_and(|ext| ext == "lock")
        {
            self.locks.push(path);
        } else {
            return Err(io::Error::other("unknown incremental entry"));
        }
        Ok(())
    }

    /// rustc creates a new sibling of the read-only session. The session locks
    /// and the parent are private, so no writer needs to follow a link to disk.
    fn link(self, source: &Path, stage: &Path) -> io::Result<()> {
        for path in &self.dirs {
            if path.components().count() == 1 {
                fs::create_dir(stage.join(path))?;
            } else {
                symlink(source.join(path), stage.join(path))?;
            }
        }
        for path in self.locks {
            File::create_new(stage.join(path))?;
        }
        Ok(())
    }
}

fn complete(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.starts_with("s-") && !name.ends_with("-working"))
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
            fs::write(session.with_extension("lock"), b"").unwrap();
        }
        super::super::begin(cache.path(), 8192, None).unwrap();
        let load = |name| folder(&dir, source.path(), name, None);
        let loaded = load("a").expect("room for the first crate");
        assert_eq!(
            fs::read_link(loaded.join("a-123/s-456")).unwrap(),
            source.path().join("a-123/s-456"),
            "rustc should read the old session in place"
        );
        assert_eq!(
            fs::read(loaded.join("a-123/s-456/work.o")).unwrap(),
            b"contents"
        );
        assert_eq!(load("a").unwrap(), loaded);
        let old = source.path().join("a-123/s-456");
        fs::rename(&old, old.with_file_name("s-789")).unwrap();
        fs::rename(old.with_extension("lock"), old.with_file_name("s-789.lock")).unwrap();
        assert_eq!(load("a").unwrap(), loaded);
        let now = fs::read_link(loaded.join("a-123/s-789")).unwrap();
        assert_eq!(now, old.with_file_name("s-789"));
        assert!(loaded.join("a-123/s-456").symlink_metadata().is_err());
        assert!(load("b").is_err());
        assert!(!dir.join("b").exists());
        super::super::begin(cache.path(), 8192, None).unwrap();
        std::os::unix::fs::symlink(&loaded, source.path().join("b-123/foreign")).unwrap();
        assert!(load("b").is_err());
        assert!(!dir.join("b").exists());
    }
}
