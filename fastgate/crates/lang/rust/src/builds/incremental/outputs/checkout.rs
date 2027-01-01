//! In a checkout, plain Cargo owns the directories. Redirect only the link
//! output. A lost file makes Cargo rebuild, a lost directory link stops it.

use super::{directory, parent, temporary};
use crate::builds::{
    incremental::{argument, crate_name},
    old,
};
use fastgate_queue::builds::packages::{self, Publish};
use rustix::fs::{self as rx, StatVfsMountFlags};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(in crate::builds::incremental) struct Link {
    _pin: File,
    available: u64,
    stage: tempfile::TempDir,
    disk: PathBuf,
    visible: PathBuf,
    index: usize,
    metadata: std::cell::Cell<bool>,
}

fn layout<'a>(words: &[OsString], source: &Path, out: &'a Path) -> Option<(&'a Path, &'a str)> {
    let unit = out.parent()?;
    let relative = unit.strip_prefix(source.parent()?).ok()?;
    let hash = unit.file_name()?.to_str()?;
    let suffix = format!("extra-filename=-{hash}");
    if !out.ends_with("out")
        || !relative.starts_with("build")
        || !old::days::unit_key(unit.strip_prefix(source.parent()?.parent()?).ok()?)
        || !directory(out, false)
        || !words.iter().any(|w| w == OsStr::new(&suffix))
        || words.iter().any(|w| w == "-o")
    {
        return None;
    }
    Some((unit.parent()?, hash))
}

fn destination(words: &[OsString], hash: &str, test: bool) -> Option<(usize, String)> {
    let name = crate_name(words)?;
    let (emit, file) = if test && words.iter().any(|w| w == "--test") {
        ("--emit=dep-info,link", format!("{name}-{hash}"))
    } else if !test && matches!(argument(words, "--crate-type")?.to_str()?, "lib" | "rlib") {
        (
            "--emit=dep-info,metadata,link",
            format!("lib{name}-{hash}.rlib"),
        )
    } else {
        return None;
    };
    words.iter().find(|w| *w == emit)?;
    Some((words.iter().position(|w| w == "--out-dir")? + 1, file))
}

// After reboot a different user could create a name in a public tmpfs first.
// Route the link through the account's private runtime directory for this boot.
fn visible(path: &Path) -> Option<PathBuf> {
    if fastgate_queue::Store::uses_private_fixture() {
        return Some(path.into());
    }
    let root = fastgate_base::fs::memory::mount();
    let uid = rustix::process::geteuid().as_raw();
    let runtime = PathBuf::from(format!("/run/user/{uid}"));
    if !directory(&runtime, true) {
        return None;
    }
    let boot = fastgate_queue::machine::boot_id().ok()?;
    let alias = runtime.join(format!("fastgate-ram-{boot}"));
    if fs::read_link(&alias).ok().as_deref() != Some(root) {
        let _ = symlink(root, &alias);
        if fs::read_link(&alias).ok()?.as_path() != root {
            return None;
        }
    }
    Some(alias.join(path.strip_prefix(root).ok()?))
}

fn prior(disk: &Path, visible: &Path) -> Option<u64> {
    match disk.symlink_metadata() {
        Ok(m) if m.is_file() && m.nlink() == 1 => Some(m.blocks().saturating_mul(512)),
        Ok(m) if m.is_symlink() && fs::read_link(disk).ok()? == visible => Some(0),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(0),
        _ => None,
    }
}

impl Link {
    pub(in crate::builds::incremental) fn claim(
        words: &[OsString],
        notes: &Path,
        source: &Path,
        out: &Path,
        test: bool,
    ) -> Option<Self> {
        let (package, hash) = layout(words, source, out)?;
        let (index, file) = destination(words, hash, test)?;
        let dir = notes.parent()?;
        if test
            && rx::statvfs(dir)
                .ok()?
                .f_flag
                .contains(StatVfsMountFlags::NOEXEC)
        {
            return None;
        }
        let disk = out.join(&file);
        let ram = dir.join(format!("link-{hash}"));
        let visible = visible(&ram.join(&file))?;
        let last = prior(&disk, &visible)?;
        let (pin, available) = packages::reserve_link(&ram, package, notes, last, test).ok()?;
        if !ram.try_exists().ok()? {
            fs::DirBuilder::new().mode(0o700).create(&ram).ok()?;
        }
        if !directory(&ram, true) {
            return None;
        }
        Some(Self {
            _pin: pin,
            available,
            stage: temporary(&ram).ok()?,
            disk,
            visible,
            index,
            metadata: std::cell::Cell::new(false),
        })
    }

    fn staged(&self) -> PathBuf {
        self.stage
            .path()
            .join(self.disk.file_name().expect("output name"))
    }

    pub(in crate::builds::incremental) fn args(
        &self,
        words: &[OsString],
        run: &mut std::process::Command,
    ) {
        // An explicit link destination in --emit changes rustc's incremental
        // hash. The output directory can move without invalidating a session.
        run.args(&words[..self.index])
            .arg(self.stage.path())
            .args(&words[self.index + 1..]);
    }

    // Cargo may start the next crate as soon as rustc reports metadata.
    // Give it the finished metadata at the original path before forwarding.
    pub(in crate::builds::incremental) fn forward(&self, line: &[u8]) -> io::Result<()> {
        if let Ok(message) = serde_json::from_slice::<serde_json::Value>(line)
            && message["$message_type"] == "artifact"
            && message["emit"] == "metadata"
        {
            self.install(&self.staged().with_extension("rmeta"))?;
            self.metadata.set(true);
        }
        Ok(())
    }

    fn install(&self, from: &Path) -> io::Result<()> {
        let dir = parent(&self.disk)?;
        let dest = dir.join(from.file_name().ok_or(rustix::io::Errno::INVAL)?);
        let copy = copy_file(from, dir)?;
        copy.persist(dest).map_err(|e| e.error)?;
        Ok(())
    }

    pub(in crate::builds::incremental) fn publish(self) -> io::Result<()> {
        let from = self.staged();
        let folder = parent(self.stage.path())?;
        let meta = from.symlink_metadata()?;
        if !meta.is_file() {
            return Err(io::Error::other("missing compiler output"));
        }
        for file in fs::read_dir(self.stage.path())? {
            let path = file?.path();
            if path != from && !(self.metadata.get() && path == from.with_extension("rmeta")) {
                self.install(&path)?;
            }
        }
        // The edit can make the binary much larger than its previous build.
        // Never retain more than the queue set aside for this generation.
        if meta.blocks().saturating_mul(512) > self.available {
            return self.install(&from);
        }
        let stage = temporary(parent(&self.disk)?)?;
        let link = stage.path().join("link");
        symlink(&self.visible, &link)?;
        let name = from.file_name().expect("link output");
        fs::rename(&from, folder.join(name))?;
        fs::rename(&link, &self.disk)
    }
}

// A plain Cargo call may overwrite an earlier link, even while we stage
// a copy. Only hold its locks for the final check and atomic replacement.
pub(super) fn save(ram: &Path, package: &Path, written: &AtomicU64) -> io::Result<Publish> {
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
            copy.persist(&path).map_err(|e| e.error)?;
            File::open(parent(&path)?)?.sync_all()?;
        }
        Ok(())
    }))
}

fn copy_file(source: &Path, dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    let meta = source.symlink_metadata()?;
    if !meta.is_file() {
        return Err(rustix::io::Errno::INVAL.into());
    }
    let copy = tempfile::NamedTempFile::new_in(dir)?;
    if fs::copy(source, copy.path())? != meta.len() {
        return Err(io::Error::other("incomplete output copy"));
    }
    copy.as_file().set_modified(meta.modified()?)?;
    Ok(copy)
}

#[cfg(test)]
mod tests;
