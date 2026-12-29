//! rustc names completed sessions uniquely. Add a missing session and its
//! lock, never replace a directory that Cargo or another save has published.

use super::{directory, seed};
use fastgate_base::fs::tree::{DIRECTORY, WITHIN};
use fastgate_queue::builds::packages::Publish;
use rustix::fs::{self as rx, Mode, OFlags, RenameFlags};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

struct Session {
    stage: tempfile::TempDir,
    unit: File,
    name: PathBuf,
    lock: PathBuf,
}

pub(super) fn stage(ram: &Path, disk: &Path, written: &AtomicU64) -> io::Result<Publish> {
    if ram
        .file_name()
        .is_some_and(|name| name.len() == 21 && name.as_encoded_bytes().starts_with(b"unit-"))
    {
        return super::outputs::save(ram, disk, written);
    }
    if !directory(ram, true) || !directory(disk, false) {
        return Err(io::Error::other("unverified compiler notes"));
    }
    let base = rx::open(disk, DIRECTORY, Mode::empty())?;
    let mut sessions = Vec::new();
    for entry in fs::read_dir(ram)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            return Err(io::Error::other("unexpected incremental unit"));
        }
        for session in fs::read_dir(entry.path())? {
            let session = session?;
            if !session.file_type()?.is_dir() || !seed::complete(&session.path()) {
                continue;
            }
            let unit = rx::openat2(&base, entry.file_name(), DIRECTORY, Mode::empty(), WITHIN)?;
            let name = PathBuf::from(session.file_name());
            if !disk.join(entry.file_name()).join(&name).try_exists()? {
                let copy = Session::copy(unit.into(), name, &session.path(), written)?;
                sessions.push(copy);
            }
        }
    }
    Ok(Box::new(move || {
        sessions.into_iter().try_for_each(Session::publish)
    }))
}

impl Session {
    fn copy(unit: File, name: PathBuf, from: &Path, written: &AtomicU64) -> io::Result<Self> {
        use std::os::fd::AsRawFd;
        let path = format!("/proc/self/fd/{}", unit.as_raw_fd());
        let stage = tempfile::Builder::new()
            .prefix(".saving-")
            .tempdir_in(path)?;
        let source = rx::open(from, DIRECTORY, Mode::empty())?;
        for part in fs::read_dir(from)? {
            let part = part?;
            if !part.file_type()?.is_file() {
                return Err(io::Error::other("invalid session member"));
            }
            let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK;
            let input = rx::openat2(&source, part.file_name(), flags, Mode::empty(), WITHIN)?;
            let mut output = File::create_new(stage.path().join(part.file_name()))?;
            let bytes = io::copy(&mut File::from(input), &mut output)?;
            written.fetch_add(bytes, Ordering::Relaxed);
            output.sync_all()?;
        }
        File::open(stage.path())?.sync_all()?;
        let lock = lock_name(from)?;
        Ok(Self {
            stage,
            unit,
            name,
            lock,
        })
    }

    fn publish(self) -> io::Result<()> {
        let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
        let mode = Mode::RUSR | Mode::WUSR;
        match rx::openat2(&self.unit, &self.lock, flags, mode, WITHIN) {
            Ok(lock) => File::from(lock).sync_all()?,
            Err(rustix::io::Errno::EXIST) => {
                rx::openat2(&self.unit, &self.lock, OFlags::PATH, Mode::empty(), WITHIN)?;
            }
            Err(e) => return Err(e.into()),
        }
        let stage = self.stage.path().file_name().expect("temporary directory");
        rx::renameat_with(
            &self.unit,
            stage,
            &self.unit,
            &self.name,
            RenameFlags::NOREPLACE,
        )?;
        self.unit.sync_all()
    }
}

pub(super) fn lock_name(session: &Path) -> io::Result<PathBuf> {
    let stem = session
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.rsplit_once('-'))
        .map(|(stem, _)| stem)
        .ok_or_else(|| io::Error::other("invalid incremental session name"))?;
    let lock = PathBuf::from(format!("{stem}.lock"));
    if !session.with_file_name(&lock).symlink_metadata()?.is_file() {
        return Err(io::Error::other("missing incremental session lock"));
    }
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_only_new_complete_sessions_and_count_the_copy_once() {
        let ram = tempfile::tempdir_in("/dev/shm").unwrap();
        let disk = tempfile::tempdir().unwrap();
        fs::create_dir(disk.path().join("a-123")).unwrap();
        let name = "a-123/s-a-1-hash";
        let session = ram.path().join(name);
        fs::create_dir_all(&session).unwrap();
        fs::write(session.join("output"), b"current").unwrap();
        fs::write(session.with_file_name("s-a-1.lock"), []).unwrap();
        fs::create_dir(session.with_file_name("s-b-2-working")).unwrap();
        let bytes = AtomicU64::new(0);
        let save = || stage(ram.path(), disk.path(), &bytes).unwrap();
        let publish = save();
        assert!(!disk.path().join(name).exists());
        publish().unwrap();
        save()().unwrap();
        assert_eq!(bytes.load(Ordering::Relaxed), 7);
        assert_eq!(
            fs::read(disk.path().join(name).join("output")).unwrap(),
            b"current"
        );
        assert!(!disk.path().join("a-123/s-b-2-working").exists());
    }
}
