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
        let runtime = runtime_dir();
        let fallback = home.join("scratch");
        let (root, other) = match runtime_root(&runtime) {
            Ok(path) => (path, fallback),
            Err(_) => {
                warnings.push(warning(
                    "no usable runtime directory; private scratch is in the fast-gate home",
                ));
                (
                    private(&fallback).map_err(cannot)?,
                    runtime.join("fastgate/scratch"),
                )
            }
        };
        let other_fault = sweep_existing(&other).err();
        let _serial = lock(&root.join(ROOT_LOCK), FlockArg::LockExclusive).map_err(cannot)?;
        let faults = [other_fault, sweep(&root).err()]
            .into_iter()
            .flatten()
            .map(|err| err.to_string())
            .collect();
        recovery_result(faults).map_err(cannot)?;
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
    pub fn sweep_only(home: &Path, diagnostics: &mut Vec<Diagnostic>) {
        for root in [runtime_dir().join("fastgate/scratch"), home.join("scratch")] {
            if let Err(why) = sweep_existing(&root) {
                diagnostics.push(*cannot(why));
            }
        }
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
    check_private(path)?;
    Ok(path.to_owned())
}

fn check_private(path: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_dir()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o700
    {
        return Err(io::Error::other(format!(
            "{} is not a private directory",
            path.display()
        )));
    }
    Ok(())
}

fn runtime_dir() -> PathBuf {
    Path::new("/run/user").join(rustix::process::geteuid().as_raw().to_string())
}

fn runtime_root(path: &Path) -> io::Result<PathBuf> {
    check_private(path)?;
    let root = private(&path.join("fastgate"))?;
    private(&root.join("scratch"))
}

fn sweep_existing(path: &Path) -> io::Result<()> {
    match check_private(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    }
    let _lock = lock(&path.join(ROOT_LOCK), FlockArg::LockExclusive)?;
    sweep(path)
}

fn sweep(root: &Path) -> io::Result<()> {
    let mut faults = Vec::new();
    for result in std::fs::read_dir(root)?.map(|e| e.and_then(|entry| sweep_entry(&entry))) {
        if let Err(e) = result {
            faults.push(e.to_string());
        }
    }
    recovery_result(faults)
}

fn recovery_result(faults: Vec<String>) -> io::Result<()> {
    if faults.is_empty() {
        Ok(())
    } else {
        Err(io::Error::other(faults.join("; ")))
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
    let mut faults = Vec::new();
    for entry in std::fs::read_dir(path)? {
        if let Err(why) = entry.and_then(|entry| recover_entry(path, &entry)) {
            faults.push(why.to_string());
        }
    }
    recovery_result(faults)
}

fn recover_entry(path: &Path, entry: &std::fs::DirEntry) -> io::Result<()> {
    use crate::process::{scope, tree};
    let name = entry.file_name();
    if name == "scope" {
        let unit = std::fs::read_to_string(entry.path())?;
        let run = path
            .file_name()
            .and_then(|id| id.to_str())
            .ok_or_else(|| io::Error::other("invalid scratch run ID"))?;
        return scope::recover(run, unit.trim()).map_err(io::Error::other);
    }
    if !name.as_encoded_bytes().starts_with(b"group-") {
        return Ok(());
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
    .map_err(io::Error::other)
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
