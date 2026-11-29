//! Atomic writes: a file is written under a temporary name in the same folder, flushed to disk, then
//! renamed over the target, and the folder is flushed too. A reader sees the old file or the new one,
//! never part of one, and a process killed mid-write leaves the old file whole.
//!
//! A killed writer leaves its temporary file behind. Its name is [`TEMP_PREFIX`], the writer's
//! process ID and a random part, so readers skip it and a later prune can tell whether its owner
//! still runs.

use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The start of every temporary name. Readers skip names that start with it.
pub const TEMP_PREFIX: &str = ".fg-tmp-";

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

/// Replaces `path` with `bytes`, atomically: a reader sees the old file or the new one, whole.
pub fn write(path: &Path, bytes: &[u8]) -> fast_gate_diag::Result<Written> {
    write_with(path, |f| f.write_all(bytes))
}

/// Replaces `path` with what `fill` writes. The new file keeps the old one's permissions, or is
/// private to its owner when new. A link at `path` is refused, never replaced, because replacing
/// it would move the entry out of the home's control.
pub fn write_with(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> fast_gate_diag::Result<Written> {
    let (dir, temp) = prepare(path, fill)?;
    temp.persist(path)
        .map_err(|e| fail(path, "renamed into place", e.error))?;
    Ok(flushed(&dir))
}

/// Writes `bytes` at `path` only if nothing is there yet. Returns whether this call created it;
/// `false` means another writer was first, and its file stands.
pub fn create_new(path: &Path, bytes: &[u8]) -> fast_gate_diag::Result<(bool, Written)> {
    let (dir, temp) = prepare(path, |f| f.write_all(bytes))?;
    match temp.persist_noclobber(path) {
        Ok(_) => Ok((true, flushed(&dir))),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => Ok((false, Written::Durable)),
        Err(e) => Err(fail(path, "published", e.error)),
    }
}

/// A flushed temporary file beside `path`, holding what `fill` wrote, with `path`'s mode.
fn prepare(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> fast_gate_diag::Result<(PathBuf, tempfile::NamedTempFile)> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf();
    let old = match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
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
        .prefix(&format!("{TEMP_PREFIX}{}-", std::process::id()))
        .tempfile_in(&dir)
        .map_err(|e| fail(path, "written (no temporary file)", e))?;
    if let Some(perms) = old {
        temp.as_file()
            .set_permissions(perms)
            .map_err(|e| fail(path, "given its old permissions", e))?;
    }
    fill(temp.as_file_mut()).map_err(|e| fail(path, "written", e))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| fail(path, "flushed to disk", e))?;
    Ok((dir, temp))
}

fn flushed(dir: &Path) -> Written {
    match sync_dir(dir) {
        Ok(()) => Written::Durable,
        Err(e) => Written::DurabilityUnknown(e),
    }
}

fn fail(path: &Path, what: &str, e: io::Error) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            &code::HOME_IO,
            format!("{} could not be {what}: {e}", path.display()),
        )
        .at(Location::file(path)),
    )
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Creates `dir` and each missing folder above it, private to the owner (mode 0700 on Unix), and
/// flushes each new folder's parent so the folder survives a power cut.
pub fn create_dir(dir: &Path) -> fast_gate_diag::Result<()> {
    let missing: Vec<&Path> = dir
        .ancestors()
        .take_while(|p| !p.as_os_str().is_empty() && std::fs::symlink_metadata(p).is_err())
        .collect();
    for d in missing.into_iter().rev() {
        match private_dir_builder().create(d) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && d.is_dir() => continue,
            Err(e) => return Err(fail(d, "created", e)),
        }
        if let Some(parent) = d.parent().filter(|p| !p.as_os_str().is_empty()) {
            sync_dir(parent).map_err(|e| fail(parent, "flushed after a new folder", e))?;
        }
    }
    Ok(())
}

fn private_dir_builder() -> std::fs::DirBuilder {
    #[allow(unused_mut)]
    let mut b = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    fn landed(w: fast_gate_diag::Result<Written>) {
        assert!(matches!(w.expect("write"), Written::Durable));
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
        create_dir(&deep).expect("create");
        create_dir(&deep).expect("again");
        for d in [dir.path().join("a"), deep] {
            let mode = std::fs::metadata(&d).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{}", d.display());
        }
    }
}
