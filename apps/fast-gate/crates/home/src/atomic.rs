//! Atomic writes: a file is written under a temporary name in the same folder, flushed to disk, then
//! renamed over the target, and the folder is flushed too. A reader sees the old file or the new one,
//! never part of one, and a process killed mid-write leaves the old file whole.
//!
//! A killed writer leaves its temporary file behind. Its name starts with [`TEMP_PREFIX`], so readers
//! skip it and a later prune can remove it.

use fast_gate_diag::{Diagnostic, Location, codes::home as code};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

/// The name prefix of every temporary file.
pub const TEMP_PREFIX: &str = ".fg-tmp-";

/// Replaces the file at `path` with `bytes`, atomically.
pub fn write(path: &Path, bytes: &[u8]) -> fast_gate_diag::Result<()> {
    write_with(path, |f| f.write_all(bytes))
}

/// Replaces the file at `path` with what `fill` writes, atomically. Use it for content too large to
/// hold in memory at once.
pub fn write_with(
    path: &Path,
    fill: impl FnOnce(&mut File) -> io::Result<()>,
) -> fast_gate_diag::Result<()> {
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let fail = |what: &str, e: io::Error| {
        Box::new(
            Diagnostic::error(
                &code::HOME_IO,
                format!("{} could not be {what}: {e}", path.display()),
            )
            .at(Location::file(path)),
        )
    };
    let mut temp = tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(dir)
        .map_err(|e| fail("written (no temporary file)", e))?;
    fill(temp.as_file_mut()).map_err(|e| fail("written", e))?;
    temp.as_file()
        .sync_all()
        .map_err(|e| fail("flushed to disk", e))?;
    temp.persist(path)
        .map_err(|e| fail("renamed into place", e.error))?;
    sync_dir(dir).map_err(|e| fail("recorded in its folder", e))
}

/// Flushes a folder, so a rename in it survives a power cut.
fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_replaces_the_file_and_leaves_no_temporary() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        write(&path, b"one").expect("write");
        write(&path, b"two").expect("write");
        assert_eq!(std::fs::read(&path).expect("read"), b"two");
        let names: Vec<_> = std::fs::read_dir(dir.path()).expect("list").collect();
        assert_eq!(names.len(), 1);
    }

    #[test]
    fn a_failed_fill_leaves_the_old_file() {
        let dir = tempfile::tempdir().expect("temp");
        let path = dir.path().join("f");
        write(&path, b"old").expect("write");
        let err = write_with(&path, |f| {
            f.write_all(b"half")?;
            Err(io::Error::other("stopped"))
        })
        .expect_err("fill failed");
        assert_eq!(err.code.id, code::HOME_IO.id);
        assert_eq!(std::fs::read(&path).expect("read"), b"old");
    }
}
