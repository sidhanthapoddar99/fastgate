//! Reuse a version receipt only when both the probe and the check execute the pinned ELF.

use super::{Ctx, invoke};
use crate::unit::Unit;
use fast_gate_home::{atomic, entry_dir, regular};
use rustix::fs::{Access, AtFlags, CWD, Mode, OFlags, accessat, open};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::{Path, PathBuf};

const MAX_BINARY: u64 = 128 * 1024 * 1024;
const MAX_RECEIPT: usize = 1024;
const SLOTS: u64 = 128;

#[derive(Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    mtime: (i64, i64),
    ctime: (i64, i64),
    mode: u32,
}

impl Identity {
    fn from(meta: &Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            mtime: (meta.mtime(), meta.mtime_nsec()),
            ctime: (meta.ctime(), meta.ctime_nsec()),
            mode: meta.mode(),
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    binary: Identity,
    sha256: [u8; 32],
    version: String,
}

pub(super) struct Binary {
    // The same descriptor stays open during every supervised child and the two identity checks.
    file: File,
    identity: Identity,
    path: PathBuf,
    directory: File,
}

impl Binary {
    pub(super) fn open(unit: &Unit, ctx: &Ctx<'_>) -> Option<Self> {
        let cache = ctx.control.tool_versions?;
        if !unit.launcher.is_empty() || loader_override() {
            return None;
        }
        let path = program_path(unit, ctx.root)?.canonicalize().ok()?;
        accessat(CWD, &path, Access::EXEC_OK, AtFlags::EACCESS).ok()?;
        let file = regular::open(&path).ok()??;
        let metadata = file.metadata().ok()?;
        if metadata.len() > MAX_BINARY
            || metadata.mode() & 0o111 == 0
            || metadata.mode() & 0o6000 != 0
        {
            return None;
        }
        let mut magic = [0; 4];
        file.read_exact_at(&mut magic, 0).ok()?;
        if magic != *b"\x7fELF" {
            return None;
        }
        let directory = open_private_cache(cache)?;
        Some(Self {
            file,
            identity: Identity::from(&metadata),
            path,
            directory,
        })
    }

    pub(super) fn command(&self, unit: &Unit) -> Unit {
        let mut pinned = unit.clone();
        pinned.launcher = [
            "/bin/bash",
            "-p",
            "-c",
            r#"exec -a "$1" -- "$2" "${@:3}""#,
            "fast-gate-pinned-tool",
            program(unit),
        ]
        .map(str::to_owned)
        .to_vec();
        pinned.executable = Some(descriptor(&self.file).display().to_string());
        pinned
    }

    pub(super) fn version(&self, unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<String> {
        self.verify(unit, ctx)?;
        let entry = self.entry(unit);
        if let Some(version) = self.cached(&entry, unit) {
            return Ok(version);
        }
        // Atomic receipts remain safe if this optional cache cannot be locked. A concurrent
        // first use may then make its own probe without changing the tool's verdict.
        let held = lock_entry(&entry);
        if held.is_some()
            && let Some(version) = self.cached(&entry, unit)
        {
            return Ok(version);
        }
        let version = invoke::version(&self.command(unit), ctx)?;
        self.verify(unit, ctx)?;
        if held.is_some()
            && let Ok(sha256) = self.hash()
        {
            self.verify(unit, ctx)?;
            let receipt = Receipt {
                binary: self.identity.clone(),
                sha256,
                version: version.clone(),
            };
            if let Ok(bytes) = serde_json::to_vec(&receipt) {
                let _ = atomic::write(&entry, &bytes);
            }
        }
        Ok(version)
    }

    pub(super) fn verify(&self, unit: &Unit, ctx: &Ctx<'_>) -> invoke::Result<()> {
        let same = |meta: Metadata| Identity::from(&meta) == self.identity;
        if !self.file.metadata().is_ok_and(same)
            || !program_path(unit, ctx.root)
                .and_then(|path| path.canonicalize().ok())
                .is_some_and(|path| path == self.path && path.metadata().is_ok_and(same))
        {
            return Err(invoke::error(
                &fast_gate_diag::codes::lint::INPUT_CHANGED,
                format!(
                    "{}: the verified tool binary changed while checking",
                    unit.name
                ),
            ));
        }
        Ok(())
    }

    fn hash(&self) -> io::Result<[u8; 32]> {
        let mut sha = Sha256::new();
        let mut file = (&self.file).take(self.identity.size + 1);
        let mut bytes = [0; 16 * 1024];
        let mut read = 0;
        loop {
            let count = file.read(&mut bytes)?;
            if count == 0 {
                break;
            }
            read += count as u64;
            sha.update(&bytes[..count]);
        }
        if read != self.identity.size {
            return Err(io::Error::other("the binary length changed"));
        }
        Ok(sha.finalize().into())
    }

    fn entry(&self, unit: &Unit) -> PathBuf {
        let slot = (self.identity.inode ^ self.identity.device.rotate_left(19)) % SLOTS;
        descriptor(&self.directory).join(format!("{}-{slot}.json", unit.tool.name()))
    }

    fn cached(&self, entry: &Path, unit: &Unit) -> Option<String> {
        let bytes = regular::read(entry, MAX_RECEIPT).ok()??;
        let receipt: Receipt = serde_json::from_slice(&bytes).ok()?;
        (receipt.binary == self.identity && receipt.version == unit.version)
            .then_some(receipt.version)
    }
}

fn open_private_cache(cache: &Path) -> Option<File> {
    let _ = entry_dir(cache).ok()?;
    let directory = File::from(
        open(
            cache,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    let dm = directory.metadata().ok()?;
    if dm.uid() != rustix::process::geteuid().as_raw() || dm.mode() & 0o077 != 0 {
        return None;
    }
    Some(directory)
}

fn lock_entry(entry: &Path) -> Option<File> {
    let lock = File::from(
        open(
            entry.with_extension("lock"),
            OFlags::CREATE | OFlags::RDWR | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )
        .ok()?,
    );
    (lock.metadata().is_ok_and(|meta| meta.is_file()) && lock.try_lock().is_ok()).then_some(lock)
}

fn descriptor(file: &File) -> PathBuf {
    PathBuf::from(format!(
        "/proc/{}/fd/{}",
        std::process::id(),
        file.as_raw_fd()
    ))
}

fn program(unit: &Unit) -> &str {
    unit.executable
        .as_deref()
        .unwrap_or_else(|| unit.tool.name())
}

fn program_path(unit: &Unit, root: &Path) -> Option<PathBuf> {
    let cwd = unit.cwd(root);
    let program = program(unit);
    if program.contains('/') {
        return Some(cwd.join(program));
    }
    // Refuse ambiguous search results. The normal launcher can try other PATH entries.
    for directory in std::env::split_paths(&std::env::var_os("PATH")?) {
        let entry = cwd.join(directory).join(program);
        match entry.metadata() {
            Ok(meta) if meta.is_file() && meta.mode() & 0o111 != 0 => return Some(entry),
            Err(error) if error.kind() == io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    None
}

fn loader_override() -> bool {
    std::env::vars_os().any(|(name, _)| name.as_encoded_bytes().starts_with(b"LD_"))
        || std::fs::symlink_metadata("/etc/ld.so.preload").is_ok()
}

#[cfg(test)]
mod tests;
