//! A delayed publisher may commit only while it owns the destination's unchanged generation.

use super::{Written, fail, prepare_with};
use std::{
    fs::{File, OpenOptions},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::Instant,
};

/// Stages a durable file, then authorizes its rename before `until` under a directory lock.
/// All writers of this destination must use this fence. Bound the caller's wait separately
/// when filesystem operations can stall.
pub fn write_before(path: &Path, bytes: &[u8], until: Instant) -> fastgate_diag::Result<Written> {
    write_with_sync(path, bytes, until, File::sync_all)
}

fn write_with_sync(
    path: &Path,
    bytes: &[u8],
    until: Instant,
    sync_file: impl FnOnce(&File) -> io::Result<()>,
) -> fastgate_diag::Result<Written> {
    check_deadline(path, until)?;
    let dir = open_parent(path)?;
    let name = path.file_name().ok_or_else(|| {
        fail(
            path,
            "published",
            io::Error::other("the destination has no file name"),
        )
    })?;
    // Both the temporary file and the final name stay inside the directory we lock.
    let pinned = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd())).join(name);
    check_deadline(path, until)?;
    let previous = destination(&pinned).map_err(|e| fail(path, "read before staging", e))?;
    let (_, temp) = prepare_with(&pinned, |file| file.write_all(bytes), sync_file)?;
    check_deadline(path, until)?;
    let lock = crate::fs::flock::FileLock::exclusive(dir)
        .map_err(|e| fail(path, "locked for publication", e))?;
    let current = destination(&pinned).map_err(|e| fail(path, "read before publication", e))?;
    if current.as_ref().map(|entry| &entry.generation)
        != previous.as_ref().map(|entry| &entry.generation)
    {
        return Err(fail(
            path,
            "published",
            io::Error::other("the destination changed while staging"),
        ));
    }
    check_deadline(path, until)?;
    temp.persist(&pinned)
        .map_err(|e| fail(path, "renamed into place", e.error))?;
    // The writer has no changes left to make. A slow directory flush cannot fence out a newer write.
    Ok(match lock.unlock().and_then(|dir| dir.sync_all()) {
        Ok(()) => Written::Durable,
        Err(why) => Written::DurabilityUnknown(why),
    })
}

fn open_parent(path: &Path) -> fastgate_diag::Result<File> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(parent)
        .map_err(|e| fail(path, "opened for publication", e))
}

fn check_deadline(path: &Path, until: Instant) -> fastgate_diag::Result<()> {
    if Instant::now() >= until {
        return Err(fail(path, "published", io::ErrorKind::TimedOut.into()));
    }
    Ok(())
}

#[derive(PartialEq, Eq)]
struct Generation {
    device: u64,
    inode: u64,
    changed: (i64, i64),
}

struct Destination {
    generation: Generation,
    // The old inode cannot be recycled while this descriptor is open.
    _pin: File,
}

fn destination(path: &Path) -> io::Result<Option<Destination>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(file) => file,
        Err(why) if why.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(why) => return Err(why),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("the destination is not a regular file"));
    }
    Ok(Some(Destination {
        generation: Generation {
            device: metadata.dev(),
            inode: metadata.ino(),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        },
        _pin: file,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, thread, time::Duration};

    #[test]
    fn a_resumed_flush_cannot_replace_a_newer_file() {
        let dir = tempfile::tempdir().expect("test folder");
        let path = dir.path().join("audit");
        let until = Instant::now() + Duration::from_secs(5);
        assert!(matches!(
            write_before(&path, b"original", until).unwrap(),
            Written::Durable
        ));
        let (started, entered) = mpsc::channel();
        let (release, stalled) = mpsc::channel();
        let old_path = path.clone();
        let old = thread::spawn(move || {
            write_with_sync(&old_path, b"old", until, |file| {
                started.send(()).unwrap();
                stalled.recv_timeout(Duration::from_secs(5)).unwrap();
                file.sync_all()
            })
        });
        entered
            .recv_timeout(Duration::from_secs(5))
            .expect("temporary flush started");
        assert!(matches!(
            write_before(&path, b"new", until).unwrap(),
            Written::Durable
        ));
        release.send(()).unwrap();
        let error = old.join().unwrap().unwrap_err();
        assert!(
            error
                .cause
                .contains("the destination changed while staging")
        );
        assert_eq!(std::fs::read(path).unwrap(), b"new");
    }

    #[test]
    fn a_staged_file_cannot_publish_after_its_deadline() {
        let dir = tempfile::tempdir().expect("test folder");
        let path = dir.path().join("audit");
        let until = Instant::now() + Duration::from_millis(200);
        let (send, receive) = mpsc::channel::<()>();
        let result = write_with_sync(&path, b"old", until, |file| {
            let remaining = until.saturating_duration_since(Instant::now());
            assert!(matches!(
                receive.recv_timeout(remaining),
                Err(mpsc::RecvTimeoutError::Timeout)
            ));
            file.sync_all()
        });
        drop(send);
        assert!(result.unwrap_err().cause.contains("timed out"));
        assert!(!path.exists());
    }
}
