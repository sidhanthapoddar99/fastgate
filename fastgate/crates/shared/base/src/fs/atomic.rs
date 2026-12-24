//! Atomic writes: a file is written under a temporary name in the same folder, flushed to disk, then
//! renamed over the target, and the folder is flushed too. A reader sees the old file or the new one,
//! never part of one, and a process killed mid-write leaves the old file whole. A file that can be
//! made again is written the same way with no flush: [`write_unflushed`].
//!
//! A killed writer leaves its temporary file behind. Its name is [`TEMP_PREFIX`], the writer's
//! process ID and a random part, so readers skip it and a later prune can tell whether its owner
//! still runs.

use super::{file, io_fault};
use fastgate_diag::Diagnostic;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod fenced;
#[cfg(target_os = "linux")]
pub use fenced::write_before;

/// The start of every temporary name. Readers skip names that start with it.
pub const TEMP_PREFIX: &str = ".fg-tmp-";

/// The start of a temporary name this process writes: [`TEMP_PREFIX`] and the process ID, so a
/// later prune can tell whether the writer still runs. Every atomic writer uses it.
pub fn temp_prefix() -> String {
    format!("{TEMP_PREFIX}{}-", std::process::id())
}

/// What a write that did not fail achieved.
#[derive(Debug)]
#[must_use = "a write whose folder flush failed has landed, but may not survive a power cut"]
pub enum Written {
    /// The file is in place and on disk, and its folder records it.
    Durable,
    /// The file is in place, and readers see it, but flushing its folder failed, so it may not
    /// survive a power cut. A caller must not retry: the write landed.
    DurabilityUnknown(io::Error),
}

impl Written {
    /// Both writes together: durable only when both are.
    pub fn and(self, other: Written) -> Written {
        match self {
            Written::Durable => other,
            unknown => unknown,
        }
    }
}

/// A flush of a folder: the real one, or a failing one in a test.
type Sync = fn(&Path) -> io::Result<()>;

/// Replaces `path` with `bytes`, atomically: a reader sees the old file or the new one, whole.
pub fn write(path: &Path, bytes: &[u8]) -> fastgate_diag::Result<Written> {
    write_with(path, |f| f.write_all(bytes))
}

/// Replaces `path` with what `fill` writes. The new file keeps the old one's permissions, or is
/// private to its owner when new. A link at `path` is refused, never replaced, because replacing
/// it would move the entry out of its folder's control.
pub fn write_with(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> fastgate_diag::Result<Written> {
    let (dir, temp) = prepare(path, fill)?;
    temp.persist(path)
        .map_err(|e| fail(path, "renamed into place", e.error))?;
    Ok(flushed(&dir, sync_dir))
}

/// As [`write`], with no wait for the disk. Everyone on this boot sees the old file or the new one,
/// whole. After a power cut the file can be empty, cut short or hold zeros, so this is for a file
/// whose reader takes such bytes as no file, and whose loss costs time and never an answer. A wait
/// stands behind everything the disk still has to write, which after a build is hundreds of
/// megabytes.
pub fn write_unflushed(path: &Path, bytes: &[u8]) -> fastgate_diag::Result<()> {
    write_unflushed_with(path, |f| f.write_all(bytes))
}

/// As [`write_with`], with no wait for the disk: see [`write_unflushed`].
pub fn write_unflushed_with(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> fastgate_diag::Result<()> {
    let (_, temp) = prepare_with(path, fill, |_| Ok(()))?;
    temp.persist(path)
        .map(drop)
        .map_err(|e| fail(path, "renamed into place", e.error))
}

/// A file that is in its place, where every reader sees it, and that the disk may not hold yet.
#[derive(Debug)]
#[must_use = "a power cut can lose the file until it is flushed"]
pub struct Landed(File);

/// As [`write_unflushed`], for a file whose loss would give a wrong answer and whose writer has a
/// lock. It puts the file in its place under the lock and lets go of the lock before it waits for
/// the disk in [`Landed::flush`].
pub fn land(path: &Path, bytes: &[u8]) -> fastgate_diag::Result<Landed> {
    let (_, temp) = prepare_with(path, |f| f.write_all(bytes), |_| Ok(()))?;
    let landed = temp.persist(path);
    landed
        .map(Landed)
        .map_err(|e| fail(path, "renamed into place", e.error))
}

impl Landed {
    /// Waits until the disk holds the file, and the folder `dir`, which it is in, records it. The
    /// file stays in its place when that fails.
    pub fn flush(self, dir: &Path) -> io::Result<()> {
        self.0.sync_all()?;
        sync_dir(dir)
    }
}

/// Writes `bytes` at `path` only if nothing is there yet. Returns whether this call created it;
/// `false` means another writer was first, and its file stands. The loser cannot know whether the
/// winner has flushed the folder yet, so it reports [`Written::DurabilityUnknown`].
pub fn create_new(path: &Path, bytes: &[u8]) -> fastgate_diag::Result<(bool, Written)> {
    create_new_with(path, bytes, sync_dir)
}

fn create_new_with(
    path: &Path,
    bytes: &[u8],
    sync: Sync,
) -> fastgate_diag::Result<(bool, Written)> {
    let (dir, temp) = prepare(path, |f| f.write_all(bytes))?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok((true, flushed(&dir, sync))),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => {
            Ok((false, Written::DurabilityUnknown(made_by_another())))
        }
        Err(e) => Err(fail(path, "published", e.error)),
    }
}

pub fn made_by_another() -> io::Error {
    io::Error::other("another process made it and may not have flushed its folder yet")
}

/// A flushed temporary file beside `path`, holding what `fill` wrote, with `path`'s mode.
fn prepare(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> fastgate_diag::Result<(PathBuf, tempfile::NamedTempFile)> {
    prepare_with(path, fill, File::sync_all)
}

fn prepare_with(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
    sync_file: impl FnOnce(&File) -> io::Result<()>,
) -> fastgate_diag::Result<(PathBuf, tempfile::NamedTempFile)> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let old = match std::fs::symlink_metadata(path) {
        Ok(m) if file::is_link(&m) => {
            return Err(fail(
                path,
                "written",
                io::Error::other("it is a symbolic link"),
            ));
        }
        Ok(m) => Some(m.permissions()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(fail(path, "read", e)),
    };
    let mut temp = tempfile::Builder::new()
        .prefix(&temp_prefix())
        .tempfile_in(&dir)
        .map_err(|e| fail(path, "written (no temporary file)", e))?;
    if let Some(perms) = old {
        temp.as_file()
            .set_permissions(perms)
            .map_err(|e| fail(path, "given its old permissions", e))?;
    }
    fill(temp.as_file_mut()).map_err(|e| fail(path, "written", e))?;
    sync_file(temp.as_file()).map_err(|e| fail(path, "flushed to disk", e))?;
    Ok((dir, temp))
}

fn flushed(dir: &Path, sync: Sync) -> Written {
    match sync(dir) {
        Ok(()) => Written::Durable,
        Err(e) => Written::DurabilityUnknown(e),
    }
}

/// `FG5005`: `path` could not be `what`, with the system's reason.
fn fail(path: &Path, what: &str, e: io::Error) -> Box<Diagnostic> {
    io_fault(path, what, &e)
}

/// Flushes the folder `dir`, so the entries made or renamed in it survive a power cut. Opening a
/// folder as a plain file is refused on Windows, so every folder flush goes through here.
pub fn flush_dir(dir: &Path) -> io::Result<()> {
    sync_dir(dir)
}

#[cfg(unix)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// A folder flush on Windows needs a handle that may write; one opened with no access is refused,
/// and every write would then read as not durable.
#[cfg(windows)]
fn sync_dir(dir: &Path) -> io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let open = super::windows_rules::folder_flush();
    File::options()
        .access_mode(open.access)
        .custom_flags(open.flags)
        .open(dir)?
        .sync_all()
}

/// Creates `dir` and each missing folder above it, private to the owner (mode 0700 on Unix), and
/// flushes each new folder's parent so the folder survives a power cut. A folder is in place once
/// made, so a failed flush, or a folder another process made meanwhile, is
/// [`Written::DurabilityUnknown`], never an error.
pub fn create_dir(dir: &Path) -> fastgate_diag::Result<Written> {
    create_dir_with(dir, sync_dir)
}

fn create_dir_with(dir: &Path, sync: Sync) -> fastgate_diag::Result<Written> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|p| !p.as_os_str().is_empty() && std::fs::symlink_metadata(p).is_err())
        .collect();
    make_each(missing.into_iter().rev(), sync)
}

/// Makes each folder, parents first. Each was missing when looked at; one that exists by now was made
/// by another process.
fn make_each<'a>(
    folders: impl Iterator<Item = &'a Path>,
    sync: Sync,
) -> fastgate_diag::Result<Written> {
    let mut written = Written::Durable;
    for d in folders {
        match private_dir_builder().create(d) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && d.is_dir() => {
                written = written.and(Written::DurabilityUnknown(made_by_another()));
                continue;
            }
            Err(e) => return Err(fail(d, "created", e)),
        }
        if let Some(parent) = d.parent().filter(|p| !p.as_os_str().is_empty()) {
            written = written.and(flushed(parent, sync));
        }
    }
    Ok(written)
}

/// A folder builder that makes each folder private to its owner: mode 0700 on Unix. On Windows a
/// new folder takes the access list of the folder it is made in.
pub fn private_dir_builder() -> std::fs::DirBuilder {
    #[allow(unused_mut)]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_diag::codes::home as code;

    #[test]
    fn a_write_with_no_wait_replaces_whole_files_the_same_way() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("note.json");
        write_unflushed(&path, b"one").expect("written");
        write_unflushed(&path, b"two").expect("replaced");
        assert_eq!(std::fs::read(&path).expect("read"), b"two");
        let failed = write_unflushed_with(&path, |file| {
            file.write_all(b"half")?;
            Err(io::Error::other("stopped"))
        });
        assert!(failed.is_err());
        assert_eq!(std::fs::read(&path).expect("read"), b"two");
        let names = std::fs::read_dir(dir.path()).expect("list").count();
        assert_eq!(names, 1, "no temporary file stays");
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&path, &link).expect("link");
            assert!(write_unflushed(&link, b"three").is_err());
        }
    }

    fn landed(w: fastgate_diag::Result<Written>) {
        assert!(matches!(w.expect("write"), Written::Durable));
    }

    fn no_flush(_: &Path) -> io::Result<()> {
        Err(io::Error::other("this folder cannot be flushed"))
    }

    #[test]
    fn a_failed_flush_after_publishing_is_durability_unknown_not_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        let (made, w) = create_new_with(&path, b"x", no_flush).expect("published");
        assert!(made);
        assert!(matches!(w, Written::DurabilityUnknown(_)));
        assert_eq!(std::fs::read(&path).expect("read"), b"x");
        let deep = dir.path().join("a/b");
        let w = create_dir_with(&deep, no_flush).expect("made, not failed");
        assert!(matches!(w, Written::DurabilityUnknown(_)));
        assert!(deep.is_dir());
    }

    #[test]
    fn the_loser_of_a_publish_or_a_folder_race_cannot_vouch_for_the_flush() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        let _ = create_new(&path, b"first").expect("first");
        let (made, w) = create_new(&path, b"second").expect("second");
        assert!(!made);
        assert!(matches!(w, Written::DurabilityUnknown(_)));
        // A folder that another process made between the check and the create.
        let d = dir.path().join("d");
        std::fs::create_dir(&d).expect("mkdir");
        let w = make_each([d.as_path()].into_iter(), sync_dir).expect("exists");
        assert!(matches!(w, Written::DurabilityUnknown(_)));
        // A folder that was there before the check is not this call's to vouch for.
        assert!(matches!(create_dir(&d).expect("exists"), Written::Durable));
    }

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_temporary() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        landed(write(&path, b"one"));
        landed(write(&path, b"two"));
        assert_eq!(std::fs::read(&path).expect("read"), b"two");
        let names: Vec<_> = std::fs::read_dir(dir.path()).expect("list").collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn a_failed_fill_leaves_the_old_file() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        landed(write(&path, b"old"));
        let err = write_with(&path, |f| {
            f.write_all(b"half")?;
            Err(io::Error::other("stopped"))
        })
        .expect_err("fill failed");
        assert_eq!(err.code.id, code::HOME_IO.id);
        assert_eq!(std::fs::read(&path).expect("read"), b"old");
    }

    #[test]
    fn create_new_never_replaces() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        assert!(create_new(&path, b"first").expect("create").0);
        assert!(!create_new(&path, b"second").expect("create").0);
        assert_eq!(std::fs::read(&path).expect("read"), b"first");
        assert_eq!(std::fs::read_dir(dir.path()).expect("list").count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_write_keeps_the_mode_and_new_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        landed(write(&path, b"new"));
        let mode = |p: &Path| std::fs::metadata(p).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&path), 0o600);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).expect("chmod");
        landed(write(&path, b"again"));
        assert_eq!(mode(&path), 0o640);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_at_the_target_is_refused_and_left() {
        let dir = tempfile::tempdir().expect("temp");
        std::fs::write(dir.path().join("real"), "keep").expect("write");
        let link = dir.path().join("f");
        std::os::unix::fs::symlink(dir.path().join("real"), &link).expect("link");
        assert!(write(&link, b"x").is_err());
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("meta")
                .file_type()
                .is_symlink()
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("real")).expect("read"),
            "keep"
        );
    }

    #[cfg(unix)]
    #[test]
    fn new_folders_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().expect("temp");
        let deep = dir.path().join("a/b");
        let _ = create_dir(&deep).expect("create");
        let _ = create_dir(&deep).expect("again");
        for d in [dir.path().join("a"), deep] {
            let mode = std::fs::metadata(&d).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", d.display());
        }
    }
}
