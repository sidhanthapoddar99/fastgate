//! Give a disk writer a private view of finished sessions from both places.
//! rustc picks the newest session. Only its newly completed siblings move
//! back to disk. A crash cannot leave a link into RAM in Cargo's tree.

use super::{directory, save::lock_name, seed::complete};
use fastgate_queue::builds::packages;
use rustix::fs::{self as rx, RenameFlags};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

pub(super) struct Spill {
    stage: tempfile::TempDir,
    source: PathBuf,
    _pin: File,
}

impl Spill {
    pub(super) fn open(ram: &Path, source: &Path) -> io::Result<Self> {
        let pin = packages::reader(ram, source)?;
        if !directory(ram, true) {
            return Err(io::Error::other("missing RAM notes"));
        }
        let parent = source.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let stage = tempfile::Builder::new()
            .prefix(".fastgate-notes-")
            .tempdir_in(parent)?;
        for entry in fs::read_dir(ram)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let unit = entry.file_name();
            let dest = stage.path().join(&unit);
            fs::create_dir(&dest)?;
            include(&entry.path(), &dest)?;
            include(&source.join(unit), &dest)?;
        }
        Ok(Self {
            stage,
            source: source.to_owned(),
            _pin: pin,
        })
    }

    pub(super) fn path(&self) -> &Path {
        self.stage.path()
    }

    // The caller keeps the reader pin through the catalogue update.
    pub(super) fn finish(&self) -> io::Result<bool> {
        let mut published = false;
        for entry in fs::read_dir(self.stage.path())? {
            let entry = entry?;
            let unit = self.source.join(entry.file_name());
            if !entry.file_type()?.is_dir() {
                continue;
            }
            for session in fs::read_dir(entry.path())? {
                let session = session?;
                if !session.file_type()?.is_dir() || !complete(&session.path()) {
                    continue;
                }
                if !unit.try_exists()? {
                    fs::create_dir(&unit)?;
                }
                if !directory(&unit, false) {
                    return Err(rustix::io::Errno::STALE.into());
                }
                let lock = lock_name(&session.path())?;
                move_new(&entry.path().join(&lock), &unit.join(lock))?;
                move_new(&session.path(), &unit.join(session.file_name()))?;
                published = true;
            }
        }
        Ok(published)
    }
}

fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    rx::renameat_with(rx::CWD, from, rx::CWD, to, RenameFlags::NOREPLACE)?;
    Ok(())
}

/// Add any newer disk generations to a hot RAM unit as well. A previous
/// refusal may have left a more recent session there.
pub(super) fn include(unit: &Path, dest: &Path) -> io::Result<()> {
    if !unit.try_exists()? {
        return Ok(());
    }
    if !directory(unit, false) || !directory(dest, false) {
        return Err(rustix::io::Errno::STALE.into());
    }
    for entry in fs::read_dir(unit)? {
        let entry = entry?;
        let session = entry.path();
        if !entry.file_type()?.is_dir() || !complete(&session) {
            continue;
        }
        let link = dest.join(entry.file_name());
        if link.try_exists()? {
            continue;
        }
        let lock = dest.join(lock_name(&session)?);
        if !lock.try_exists()? {
            File::create_new(lock)?;
        }
        symlink(&session, link)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disk_writer_reads_current_ram_and_ram_sees_the_next_disk_edit() {
        let [disk, ram, spill] = std::array::from_fn(|_| tempfile::tempdir().unwrap());
        let make = |base: &Path, stamp: &str| {
            let session = base.join(format!("s-{stamp}-1-hash"));
            fs::create_dir(&session).unwrap();
            fs::write(session.join("work"), stamp).unwrap();
            fs::write(base.join(format!("s-{stamp}-1.lock")), []).unwrap();
            session
        };
        make(disk.path(), "a");
        let newer = make(ram.path(), "b");
        fs::create_dir(ram.path().join("s-c-2-working")).unwrap();
        include(ram.path(), spill.path()).unwrap();
        include(disk.path(), spill.path()).unwrap();
        assert_eq!(
            fs::read_link(spill.path().join("s-b-1-hash")).unwrap(),
            newer
        );
        assert!(!spill.path().join("s-c-2-working").exists());
        let newest = make(disk.path(), "d");
        include(disk.path(), ram.path()).unwrap();
        assert_eq!(
            fs::read_link(ram.path().join("s-d-1-hash")).unwrap(),
            newest
        );
    }
}
