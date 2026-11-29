//! A producer's raw files are private and live only under a locked run scratch directory.

use fast_gate_diag::{Diagnostic, codes::run as code};
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const LOCK: &str = ".lock";
const ROOT_LOCK: &str = ".sweep-lock";

pub struct Scratch {
    path: PathBuf,
    _lock: Flock<File>,
    retain: AtomicBool,
}

impl Scratch {
    /// Selects runtime storage when available, then sweeps and claims one exclusive run folder.
    pub fn start(
        home: &Path,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
    ) -> fast_gate_diag::Result<Self> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .and_then(|p| runtime_root(&p).ok());
        let fallback = home.join("scratch");
        let root = match runtime {
            Some(path) => {
                sweep_fallback(&fallback, warnings);
                path
            }
            None => {
                warnings.push(warning(
                    "no usable runtime directory; private scratch is in the fast-gate home",
                ));
                private(&fallback).map_err(cannot)?
            }
        };
        let _serial = lock(&root.join(ROOT_LOCK), FlockArg::LockExclusive).map_err(cannot)?;
        sweep(&root, warnings);
        let path = root.join(run);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(cannot)?;
        let lock = lock(&path.join(LOCK), FlockArg::LockExclusive).map_err(cannot)?;
        super::super::process::owned::own_scratch(&path);
        Ok(Self {
            path,
            _lock: lock,
            retain: AtomicBool::new(false),
        })
    }

    /// An empty run can clean stale scratch without claiming a new producer directory.
    pub fn sweep_only(home: &Path, warnings: &mut Vec<Diagnostic>) {
        if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)
            && runtime.is_absolute()
        {
            sweep_fallback(&runtime.join("fastgate/scratch"), warnings);
        }
        sweep_fallback(&home.join("scratch"), warnings);
    }

    pub fn record_slice(&self, name: &str) -> fast_gate_diag::Result<()> {
        record(&self.path, "scope", name.as_bytes()).map_err(cannot)
    }

    pub fn retain_for_recovery(&self) {
        self.retain.store(true, Ordering::Relaxed);
    }

    pub fn producer(&self) -> io::Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .prefix("producer-")
            .tempdir_in(&self.path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !self.retain.load(Ordering::Relaxed)
            && let Err(e) = remove(&self.path)
        {
            eprintln!("fast-gate: private scratch could not be removed: {e}");
        }
    }
}

pub(crate) fn record(path: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = path.join(format!(".{name}.tmp"));
    std::fs::write(&temp, bytes)?;
    std::fs::rename(temp, path.join(name))
}

pub(super) fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn private(path: &Path) -> io::Result<PathBuf> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = path.symlink_metadata()?;
    if !meta.is_dir()
        || meta.uid() != std::fs::metadata("/proc/self")?.uid()
        || meta.mode() & 0o777 != 0o700
    {
        return Err(io::Error::other(format!(
            "{} is not a private directory",
            path.display()
        )));
    }
    Ok(path.to_owned())
}

fn runtime_root(path: &Path) -> io::Result<PathBuf> {
    if nix::sys::statfs::statfs(path)?.filesystem_type() != nix::sys::statfs::TMPFS_MAGIC {
        return Err(io::Error::other("the runtime directory is not on tmpfs"));
    }
    let root = private(&path.join("fastgate"))?;
    private(&root.join("scratch"))
}

fn sweep_fallback(path: &Path, warnings: &mut Vec<Diagnostic>) {
    match path.symlink_metadata() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return,
        _ => {}
    }
    match private(path).and_then(|p| lock(&p.join(ROOT_LOCK), FlockArg::LockExclusiveNonblock)) {
        Ok(_lock) => sweep(path, warnings),
        Err(e) => warnings.push(warning(&format!("home scratch could not be swept: {e}"))),
    }
}

fn sweep(root: &Path, warnings: &mut Vec<Diagnostic>) {
    let entries = match std::fs::read_dir(root) {
        Ok(entries) => entries,
        Err(e) => {
            warnings.push(warning(&format!("scratch could not be swept: {e}")));
            return;
        }
    };
    for result in entries.map(|e| e.and_then(|entry| sweep_entry(&entry))) {
        if let Err(e) = result {
            warnings.push(warning(&format!(
                "a scratch entry could not be removed: {e}"
            )));
        }
    }
}

fn sweep_entry(entry: &std::fs::DirEntry) -> io::Result<()> {
    if !entry.file_type()?.is_dir() {
        return Ok(());
    }
    let path = entry.path();
    match lock(&path.join(LOCK), FlockArg::LockExclusiveNonblock) {
        Ok(_lock) => {
            recover(&path)?;
            remove(&path)
        }
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::NotFound
            ) =>
        {
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn recover(path: &Path) -> io::Result<()> {
    use crate::process::{scope, tree};
    let scope = path.join("scope");
    match std::fs::read_to_string(&scope) {
        Ok(unit) => {
            let run = path
                .file_name()
                .and_then(|id| id.to_str())
                .ok_or_else(|| io::Error::other("invalid scratch run ID"))?;
            scope::recover(run, unit.trim()).map_err(io::Error::other)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name.to_string_lossy().starts_with("group-") {
            continue;
        }
        let text = std::fs::read_to_string(entry.path())?;
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [pid, group, start] = fields.as_slice() else {
            return Err(io::Error::other("invalid scratch group record"));
        };
        let bad = || io::Error::other("invalid scratch group identity");
        tree::recover_group(
            pid.parse().map_err(|_| bad())?,
            group.parse().map_err(|_| bad())?,
            start.parse().map_err(|_| bad())?,
        )
        .map_err(io::Error::other)?;
    }
    Ok(())
}

fn lock(path: &Path, how: FlockArg) -> io::Result<Flock<File>> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    Flock::lock(file, how).map_err(|(_, e)| e.into())
}

fn warning(why: &str) -> Diagnostic {
    Diagnostic::warning(&code::CANNOT_START, why)
}

fn cannot(why: io::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("private scratch could not be prepared: {why}"),
    ))
}
