//! Let rustc read its last complete disk session and create its next session in
//! RAM. Cargo already holds the disk build lock. Never link a writable parent.

use super::{directory, save::latest};
use crate::builds::old::versions::krate;
use fastgate_base::fs::flock::{self, FileLock};
use fastgate_base::fs::tree::{DIRECTORY, WITHIN};
use fastgate_queue::builds::packages;
use rustix::fs::{self as rx, Mode, OFlags};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::symlink;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Makes the folder in memory for the next session of the unit `key`, a library's or a `program`'s,
/// and links the unit's last session on the disk into it.
pub(super) fn folder(
    dir: &Path,
    source: &Path,
    (key, program): (&str, bool),
    units: Option<&BTreeSet<PathBuf>>,
) -> io::Result<(PathBuf, File)> {
    let dest = dir.join(key);
    let lock = dir.join(format!(".{key}.lock"));
    let lock = flock::open_private_lock(&lock, "invalid seed lock")?;
    let _guard = FileLock::exclusive(lock)?;
    let made = dest.try_exists()?;
    // A compile that failed leaves the folder, and no session of its own in it.
    let hot = made && latest(&dest.join(key)).is_ok_and(|own| own.is_some());
    let plan = (!hot)
        .then(|| Plan::for_unit(source, key, units))
        .transpose()?;
    let bytes = plan.as_ref().map_or(0, |plan| plan.bytes);
    let pin = if hot || bytes > 0 {
        packages::reserve(&dest, source, bytes)?
    } else {
        packages::reserve_new(&dest, source, other_build(source, key, program))?
    };
    match prepare(dir, source, dest, plan.filter(|_| !made)) {
        Ok(path) => Ok((path, pin)),
        Err(error) => {
            let dest = dir.join(key);
            drop(pin);
            let _ = packages::fallback(&dest, &error.to_string());
            Err(error)
        }
    }
}

/// What the largest last session took that another build of this unit's crate left on the disk, 0
/// without one. Cargo gives a crate a new unit as soon as a feature below it changes, and its notes
/// stay about as large. Packages can share a crate's name, as build scripts do.
fn other_build(source: &Path, key: &str, program: bool) -> u64 {
    let units = fs::read_dir(source).into_iter().flatten().flatten();
    let others = units.filter(|unit| {
        let name = unit.file_name();
        krate(key).is_some() && name.to_str().and_then(krate) == krate(key)
    });
    others
        .filter_map(|unit| last_session(&unit.path(), program).ok().flatten())
        .max()
        .unwrap_or(0)
}

/// The size of the last session in `unit`, when a build of a library, or of a `program`, left it.
/// rustc keeps a library's metadata beside the notes, and a mere check leaves no object file.
fn last_session(unit: &Path, program: bool) -> io::Result<Option<u64>> {
    let Some(session) = latest(unit)? else {
        return Ok(None);
    };
    let (mut bytes, mut library, mut built) = (0u64, false, false);
    for file in fs::read_dir(unit.join(session))? {
        let file = file?;
        let name = PathBuf::from(file.file_name());
        library |= name.extension().is_some_and(|ext| ext == "rmeta");
        built |= name.extension().is_some_and(|ext| ext == "o");
        bytes = bytes.saturating_add(allocated(file.metadata()?.len()));
    }
    Ok((built && library != program).then_some(bytes))
}

/// What a file of this length takes in memory, in whole pages.
fn allocated(len: u64) -> u64 {
    len.div_ceil(4096).saturating_mul(4096)
}

fn prepare(dir: &Path, source: &Path, dest: PathBuf, plan: Option<Plan>) -> io::Result<PathBuf> {
    if let Some(plan) = plan {
        plan.install(dir, source, &dest)?;
    } else {
        for unit in lost(&dest)? {
            renew((dir, source), &dest, &unit)?;
        }
        for unit in fs::read_dir(&dest)? {
            let unit = unit?;
            super::spill::include(&source.join(unit.file_name()), &unit.path())?;
        }
    }
    checked(dest)
}

impl Plan {
    fn install(self, dir: &Path, source: &Path, dest: &Path) -> io::Result<()> {
        let stage = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir_in(dir)?;
        self.link(source, stage.path())?;
        rx::renameat_with(
            rx::CWD,
            stage.path(),
            rx::CWD,
            dest,
            rx::RenameFlags::NOREPLACE,
        )?;
        Ok(())
    }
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

    fn for_unit(source: &Path, key: &str, units: Option<&BTreeSet<PathBuf>>) -> io::Result<Self> {
        let mut plan = Self::at(source)?;
        let unit = Path::new(key);
        if units.is_none_or(|mine| mine.contains(unit)) && source.join(unit).try_exists()? {
            plan.add(unit.to_owned(), 0)?;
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
            // An interrupted save never published this directory to rustc.
            if depth == 1
                && path
                    .file_name()
                    .is_some_and(|name| name.as_encoded_bytes().starts_with(b".saving-"))
            {
                return Ok(());
            }
            if depth == 1 && !complete(&path) {
                return Err(io::Error::other("unrecognized rustc session"));
            }
            self.dirs.push(path.clone());
            let folder = self.open(&path, DIRECTORY)?;
            let mut latest = None;
            for entry in rx::Dir::read_from(folder)? {
                let entry = entry?;
                let bytes = entry.file_name().to_bytes();
                if !matches!(bytes, b"." | b"..") {
                    use std::os::unix::ffi::OsStrExt;
                    let child = path.join(std::ffi::OsStr::from_bytes(bytes));
                    if depth == 0 && complete(&child) && child.extension().is_none() {
                        latest = latest.max(Some(child));
                    } else {
                        self.add(child, depth + 1)?;
                    }
                }
            }
            if let Some(session) = latest {
                self.add(session, 1)?;
            }
        } else if meta.is_file() && depth == 2 {
            self.bytes = self.bytes.saturating_add(allocated(meta.len()));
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

pub(super) fn complete(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|name| name.starts_with("s-") && !name.ends_with("-working"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_build_of_the_same_crate_and_kind_tells_the_size_of_a_new_unit() {
        let source = tempfile::tempdir().unwrap();
        let built = |unit: &str, files: &[(&str, usize)]| {
            let session = source.path().join(unit).join("s-a-1-hash");
            fs::create_dir_all(&session).unwrap();
            for (name, bytes) in files {
                fs::write(session.join(name), vec![1; *bytes]).unwrap();
            }
        };
        let sizes = || {
            [false, true].map(|program| other_build(source.path(), "app-0000000000009", program))
        };
        let library = ("metadata.rmeta", 1);
        // A mere check, and a crate whose name only starts alike.
        built("app-0000000000001", &[library, ("dep-graph.bin", 40960)]);
        built("app_core-0000000000002", &[library, ("a.o", 40960)]);
        fs::create_dir_all(source.path().join("app-0000000000003/s-b-2-working")).unwrap();
        assert_eq!(sizes(), [0, 0]);
        built("app-0000000000004", &[library, ("a.o", 8192)]);
        built("app-0000000000005", &[library, ("a.o", 1)]);
        assert_eq!(sizes(), [12288, 0]);
        built("app-0000000000006", &[("a.o", 16384)]);
        assert_eq!(sizes(), [12288, 16384]);
    }

    #[test]
    fn only_complete_owned_sessions_can_seed_a_compiler() {
        let cache = tempfile::tempdir_in("/dev/shm").unwrap();
        let source = tempfile::tempdir().unwrap();
        let session = source.path().join("a-123/s-456");
        fs::create_dir_all(&session).unwrap();
        fs::write(session.join("work.o"), b"contents").unwrap();
        fs::write(session.with_extension("lock"), b"").unwrap();
        let leftover = source.path().join("a-123/.saving-aborted");
        fs::create_dir(&leftover).unwrap();
        fs::write(leftover.join("partial"), b"incomplete").unwrap();
        fs::create_dir_all(source.path().join("a-123/s-100")).unwrap();
        fs::write(source.path().join("a-123/s-100/old"), [1; 8192]).unwrap();
        let plan = || Plan::for_unit(source.path(), "a-123", None);
        let loaded = cache.path().join("a");
        let first = plan().unwrap();
        assert_eq!(first.bytes, 4096);
        first.install(cache.path(), source.path(), &loaded).unwrap();
        assert_eq!(fs::read_link(loaded.join("a-123/s-456")).unwrap(), session);
        fs::rename(&session, session.with_file_name("s-789")).unwrap();
        assert_eq!(lost(&loaded).unwrap(), [PathBuf::from("a-123")]);
        renew((cache.path(), source.path()), &loaded, Path::new("a-123")).unwrap();
        assert!(lost(&loaded).unwrap().is_empty());
        symlink(&loaded, source.path().join("a-123/foreign")).unwrap();
        assert!(plan().is_err());
    }
}
