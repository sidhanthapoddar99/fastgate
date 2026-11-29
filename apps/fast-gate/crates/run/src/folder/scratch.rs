//! A producer's raw files are private and live only under a locked run scratch directory.

use fast_gate_diag::{Diagnostic, codes::run as code};
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod cleanup;
mod recovery;
use cleanup::clear_producers;
use recovery::{BootId, Recovered, recover};

const CLAIM: &str = ".fastgate-claim";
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
        Self::start_with_probe(home, &scratch_runtime(), run, warnings, cleanup::probe)
    }

    fn start_with_probe(
        home: &Path,
        runtime: &Path,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
        probe: impl FnOnce(&Path) -> io::Result<()>,
    ) -> fast_gate_diag::Result<Self> {
        let fallback = home.join("scratch");
        let (root, other) = match runtime_root(runtime) {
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
        try_sweep(&other, warnings);
        let _serial = lock(&root.join(ROOT_LOCK), FlockArg::LockExclusive).map_err(cannot)?;
        sweep(&root, warnings).map_err(cannot)?;
        probe(&root).map_err(|why| {
            cannot(io::Error::other(format!(
                "openat2 cleanup probe failed: {why}"
            )))
        })?;
        let path = root.join(run);
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(cannot)?;
        let lock = lock(&path.join(LOCK), FlockArg::LockExclusive).map_err(cannot)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path.join(CLAIM))
            .map_err(cannot)?;
        super::super::process::owned::own_scratch(&path);
        Ok(Self {
            path,
            _lock: lock,
            retain: AtomicBool::new(false),
        })
    }

    /// An empty run can clean stale scratch without claiming a new producer directory.
    pub fn sweep_only(home: &Path, diagnostics: &mut Vec<Diagnostic>) {
        for root in [
            scratch_runtime().join("fastgate/scratch"),
            home.join("scratch"),
        ] {
            try_sweep(&root, diagnostics);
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

#[cfg(not(feature = "test-scratch"))]
fn scratch_runtime() -> PathBuf {
    crate::process::manager::runtime_dir()
}

// Cargo enables this feature for CLI integration tests through the CLI's dev-dependency.
#[cfg(feature = "test-scratch")]
fn scratch_runtime() -> PathBuf {
    let runtime =
        PathBuf::from(std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime required"));
    assert!(runtime.is_absolute(), "fixture runtime must be absolute");
    runtime
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = clean_owned(&self.path, self.retain.load(Ordering::Relaxed)) {
            eprintln!("fast-gate: private scratch could not be cleaned: {e}");
        }
    }
}

pub(crate) fn record(path: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let temp = path.join(format!(".{name}.tmp"));
    let boot = BootId::current()?;
    std::fs::write(&temp, boot.stamp(bytes))?;
    std::fs::rename(temp, path.join(name))
}

/// Serializes owner retirement against a sweep. The owner holds the run lock, but the
/// sweeper must not open a replacement inode after the lock name has been unlinked.
pub(crate) fn clean_owned(path: &Path, keep_records: bool) -> io::Result<()> {
    with_root_lock(
        path,
        if keep_records {
            clear_producers
        } else {
            remove_run
        },
    )
}

fn with_root_lock(path: &Path, clean: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    let root = path
        .parent()
        .ok_or_else(|| io::Error::other("scratch has no root"))?;
    let _serial = match lock(&root.join(ROOT_LOCK), FlockArg::LockExclusive) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    clean(path)
}

/// Remove raw data first so an interrupted recursive removal cannot strand it without a claim.
fn remove_run(path: &Path) -> io::Result<()> {
    clear_producers(path)?;
    remove(path)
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

fn runtime_root(path: &Path) -> io::Result<PathBuf> {
    check_private(path)?;
    let root = private(&path.join("fastgate"))?;
    private(&root.join("scratch"))
}

fn try_sweep(path: &Path, warnings: &mut Vec<Diagnostic>) {
    if let Err(why) = sweep_existing(path, warnings) {
        warnings.push(warning(&format!(
            "scratch sweep at {}: {why}",
            path.display()
        )));
    }
}

fn sweep_existing(path: &Path, warnings: &mut Vec<Diagnostic>) -> io::Result<()> {
    match check_private(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    }
    let _lock = lock(&path.join(ROOT_LOCK), FlockArg::LockExclusive)?;
    sweep(path, warnings)
}

fn sweep(root: &Path, warnings: &mut Vec<Diagnostic>) -> io::Result<()> {
    let boot = BootId::current();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if let Err(why) = sweep_entry(&entry, &boot, warnings) {
            warnings.push(kept_warning(&entry.path(), &entry.path(), &why));
        }
    }
    Ok(())
}

fn sweep_entry(
    entry: &std::fs::DirEntry,
    boot: &io::Result<BootId>,
    warnings: &mut Vec<Diagnostic>,
) -> io::Result<()> {
    if !entry.file_type()?.is_dir() {
        return Ok(());
    }
    let path = entry.path();
    if !claimed(&path) {
        warnings.push(
            warning(&format!(
                "scratch folder {} has no verified fast-gate claim; skipping it",
                path.display()
            ))
            .next("fast-gate help home-folder"),
        );
        return Ok(());
    }
    match lock(&path.join(LOCK), FlockArg::LockExclusiveNonblock) {
        Ok(_lock) => match recover(&path, boot) {
            Ok(Recovered::Complete) => remove_run(&path),
            Ok(Recovered::Keep(faults)) => {
                warnings.extend(
                    faults
                        .iter()
                        .map(|(record, why)| kept_warning(&path, record, why)),
                );
                clear_producers(&path)
            }
            Err(why) => {
                warnings.push(kept_warning(&path, &path, &why));
                clear_producers(&path)
            }
        },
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

/// The claim is written once while holding the root and run locks, before producers start.
fn claimed(path: &Path) -> bool {
    path.join(CLAIM)
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
}

fn kept_warning(path: &Path, record: &Path, why: &io::Error) -> Diagnostic {
    let run = path.file_name().unwrap_or_default().to_string_lossy();
    let name = record.file_name().unwrap_or_default().to_string_lossy();
    warning(&format!(
        "scratch run `{run}` could not retire record `{name}`: {why}"
    ))
    .next("fast-gate help home-folder")
    .note("The next sweep will retry retirement.")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_openat2_refuses_the_run_before_it_has_scratch() {
        let home = tempfile::tempdir().expect("home");
        let runtime = tempfile::tempdir().expect("runtime");
        let fallback = private(&home.path().join("scratch")).expect("fallback scratch");
        let stale = private(&fallback.join("previous-claim")).expect("previous run");
        std::fs::write(stale.join(CLAIM), "").expect("previous claim");
        let run = format!("no-openat2-{}", std::process::id());
        let mut warnings = Vec::new();
        let mut scratch = None;
        let result =
            Scratch::start_with_probe(home.path(), runtime.path(), &run, &mut warnings, |root| {
                assert!(!stale.exists(), "recovery must precede admission");
                assert_eq!(root, runtime.path().join("fastgate/scratch"));
                scratch = Some(root.join(&run));
                Err(rustix::io::Errno::NOSYS.into())
            });
        let Err(fault) = result else {
            panic!("scratch was admitted without openat2");
        };
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("openat2 cleanup probe failed"));
        assert!(
            fault
                .cause
                .contains(&std::io::Error::from(rustix::io::Errno::NOSYS).to_string())
        );
        assert!(!scratch.expect("probe ran").exists());
    }

    #[test]
    fn a_sweep_cannot_enter_while_the_owner_has_unlinked_the_run_lock() {
        let fixture = tempfile::tempdir().expect("scratch root");
        let root = fixture.path();
        let run = root.join("owned-run");
        std::fs::create_dir(&run).expect("run folder");
        let lock_name = run.join(LOCK);
        let _owner = lock(&lock_name, FlockArg::LockExclusive).expect("owner lock");
        with_root_lock(&run, |path| {
            std::fs::remove_file(&lock_name)?;
            match lock(&root.join(ROOT_LOCK), FlockArg::LockExclusiveNonblock) {
                Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
                _ => panic!("sweep could enter a half-removed run"),
            }
            remove(path)
        })
        .expect("retire run");
        assert!(!run.exists());
        let _sweeper = lock(&root.join(ROOT_LOCK), FlockArg::LockExclusiveNonblock)
            .expect("sweep can start once retirement ends");
    }
}
