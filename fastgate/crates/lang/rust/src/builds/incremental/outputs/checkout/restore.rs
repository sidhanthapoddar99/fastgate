//! Return a completed checkout output to disk without removing its public name.

use super::{copy_file, directory, parent, temporary};
use crate::builds::old;
use fastgate_queue::builds::packages::{self, Publish};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Cargo may consider an existing linked test fresh after the project
/// withdrew permission to run it from RAM. Restore only our own link.
pub(crate) fn local_program(path: &Path) -> io::Result<bool> {
    if !path.is_symlink() {
        return Ok(false);
    }
    let source = path.canonicalize()?;
    let ram = parent(&source)?;
    let unit = parent(parent(path)?)?;
    let package = parent(unit)?;
    let Some(hash) = unit.file_name().and_then(OsStr::to_str) else {
        return Ok(false);
    };
    if ram.file_name() != Some(OsStr::new(&format!("link-{hash}")))
        || source.file_name() != path.file_name()
        || !packages::owned(ram, package)
    {
        return Ok(false);
    }
    stage(source, path.to_owned(), &AtomicU64::new(0))?()?;
    Ok(true)
}

// A plain Cargo call may overwrite an earlier link, even while we stage
// a copy. Only hold its locks for the final check and atomic replacement.
pub(in crate::builds::incremental::outputs) fn save(
    ram: &Path,
    package: &Path,
    written: &AtomicU64,
) -> io::Result<Publish> {
    let hash = ram
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|s| s.strip_prefix("link-"))
        .filter(|h| h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(rustix::io::Errno::INVAL)?;
    let out = package.join(hash).join("out");
    if !directory(ram, true) {
        return Err(rustix::io::Errno::STALE.into());
    }
    if !out.try_exists()? {
        return Ok(Box::new(|| Ok(())));
    }
    if !directory(&out, false) {
        return Err(rustix::io::Errno::STALE.into());
    }
    for item in fs::read_dir(ram)? {
        let item = item?;
        if item.file_type()?.is_file() {
            let path = out.join(item.file_name());
            if current(&path, &item.path())? {
                return stage(item.path(), path, written);
            }
        }
    }
    Ok(Box::new(|| Ok(())))
}

fn current(path: &Path, ram: &Path) -> io::Result<bool> {
    match path.canonicalize() {
        Ok(now) => Ok(now == ram),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn stage(ram: PathBuf, path: PathBuf, written: &AtomicU64) -> io::Result<Publish> {
    let out = parent(&path)?;
    let profile = out
        .ancestors()
        .nth(4)
        .ok_or(rustix::io::Errno::INVAL)?
        .to_owned();
    let copy = copy_file(&ram, out)?;
    written.fetch_add(copy.as_file().metadata()?.len(), Ordering::Relaxed);
    copy.as_file().sync_all()?;
    Ok(Box::new(move || {
        let _locks = old::hold(&profile).ok_or(io::ErrorKind::WouldBlock)?;
        if current(&path, &ram)? {
            save_alias(&path, &profile, copy.path())?;
            copy.persist(&path).map_err(|e| e.error)?;
            File::open(parent(&path)?)?.sync_all()?;
        }
        Ok(())
    }))
}

// Cargo may hard-link a library's symlink under the profile's root.
// Update only another name of that exact inode. A newer build wins.
fn save_alias(path: &Path, profile: &Path, copy: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if meta.nlink() == 1 || path.extension() != Some(OsStr::new("rlib")) {
        return Ok(());
    }
    let Some((name, _)) = path
        .file_stem()
        .and_then(OsStr::to_str)
        .and_then(|s| s.rsplit_once('-'))
    else {
        return Ok(());
    };
    let alias = profile.join(format!("{name}.rlib"));
    if alias
        .symlink_metadata()
        .is_ok_and(|m| m.dev() == meta.dev() && m.ino() == meta.ino())
    {
        let stage = temporary(parent(path)?)?;
        let next = stage.path().join("alias");
        fs::hard_link(copy, &next)?;
        fs::rename(&next, alias)?;
        File::open(profile)?.sync_all()?;
    }
    Ok(())
}
