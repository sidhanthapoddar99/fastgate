//! A producer's raw files are private and live only under a locked run scratch directory.

use fast_gate_diag::{Diagnostic, codes::run as code};
use nix::fcntl::{Flock, FlockArg};
use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod claim;
mod cleanup;
mod kept;
mod recovery;
mod shared;
use cleanup::{OpenRun, clear_producers, open_run};
use kept::Kept;
use recovery::{BootId, Recovered, recover};

const CLAIM: &str = ".fastgate-claim";
const LOCK: &str = ".lock";
const ROOT_LOCK: &str = ".sweep-lock";
// The producer prefix puts shared inputs under the same secure cleanup and recovery walk.
const STAGING: &str = "producer-stage";

/// The scratch root's exclusive lock. A claim marker and its `.placing-` file are written only
/// while it is held, so a sweep that holds it knows no placement is under way: a `.placing-` file
/// it finds was left by a writer that is gone.
pub(super) struct RootLock {
    root: PathBuf,
    _lock: Flock<File>,
}

impl RootLock {
    fn take(root: &Path) -> io::Result<Self> {
        Ok(Self {
            root: root.to_path_buf(),
            _lock: lock(&root.join(ROOT_LOCK), FlockArg::LockExclusive)?,
        })
    }

    /// An error unless this is the lock of `root`, so the proof cannot be borrowed from another
    /// root.
    fn covers(&self, root: &Path) -> io::Result<()> {
        if self.root == root {
            Ok(())
        } else {
            Err(io::Error::other(format!(
                "the lock of {} does not cover {}",
                self.root.display(),
                root.display()
            )))
        }
    }
}

pub struct Scratch {
    path: PathBuf,
    _lock: Flock<File>,
    retain: AtomicBool,
}

impl Scratch {
    /// Sweeps and claims an exclusive run folder in the user runtime tmpfs.
    pub fn start(
        home: &Path,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
    ) -> fast_gate_diag::Result<Self> {
        let scratch = Self::start_with_open(home, &scratch_runtime(), run, warnings, open_run)?;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(scratch.staging())
            .map_err(cannot)?;
        crate::process::owned::own_scratch(&scratch.path);
        Ok(scratch)
    }

    pub(crate) fn for_capture(run: &str) -> fast_gate_diag::Result<Self> {
        let fallback = std::env::temp_dir().join(format!(
            "fastgate-tools-{}",
            rustix::process::geteuid().as_raw()
        ));
        private(&fallback).map_err(cannot)?;
        let mut warnings = Vec::new();
        let fallback = fallback.join("scratch");
        let runtime = crate::process::manager::runtime_dir();
        let (root, legacy) = match runtime_root(&runtime) {
            Ok(root) => (root, fallback),
            Err(_) => (
                private(&fallback).map_err(cannot)?,
                runtime.join("fastgate/scratch"),
            ),
        };
        try_sweep(&legacy, &mut warnings, open_run);
        Self::start_claim(root, run, &mut warnings, open_run)
    }

    /// The private directory shared by a run's preparation steps and their consumers.
    pub fn staging(&self) -> PathBuf {
        self.path.join(STAGING)
    }

    fn start_with_open(
        home: &Path,
        runtime: &Path,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
        open_run: OpenRun,
    ) -> fast_gate_diag::Result<Self> {
        try_sweep(&home.join("scratch"), warnings, open_run);
        let root = runtime_root(runtime).map_err(cannot)?;
        Self::start_claim(root, run, warnings, open_run)
    }

    fn start_claim(
        root: PathBuf,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
        open_run: OpenRun,
    ) -> fast_gate_diag::Result<Self> {
        let serial = RootLock::take(&root).map_err(cannot)?;
        sweep(&serial, warnings, open_run).map_err(cannot)?;
        cleanup::probe(&root, open_run).map_err(|why| {
            cannot(io::Error::other(format!(
                "openat2 cleanup probe failed: {why}"
            )))
        })?;
        let path = root.join(run);
        if path.parent() != Some(root.as_path()) {
            return Err(cannot(io::Error::other("invalid scratch run ID")));
        }
        let mut claim = claim::Claim::reserve(&path, &serial).map_err(cannot)?;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map_err(cannot)?;
        claim.bind(&path, &serial).map_err(cannot)?;
        let lock = lock(&path.join(LOCK), FlockArg::LockExclusive).map_err(cannot)?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path.join(CLAIM))
            .map_err(cannot)?;
        Ok(Self {
            path,
            _lock: lock,
            retain: AtomicBool::new(false),
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(root: &Path, run: &str) -> Self {
        Self::start_claim(root.to_path_buf(), run, &mut Vec::new(), open_run)
            .expect("private scratch")
    }

    /// An empty run can clean stale scratch without claiming a new producer directory.
    pub fn sweep_only(home: &Path, diagnostics: &mut Vec<Diagnostic>) {
        for root in [
            scratch_runtime().join("fastgate/scratch"),
            home.join("scratch"),
        ] {
            try_sweep(&root, diagnostics, open_run);
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn record_slice(
        &self,
        claim: &crate::process::scope::SliceClaim,
    ) -> fast_gate_diag::Result<()> {
        let bytes = serde_json::to_vec(claim).map_err(|e| cannot(e.into()))?;
        record(&self.path, "scope", &bytes).map_err(cannot)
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
    with_root_lock(path, |path| {
        if let Some(claim) = claim::Claim::read(path)?
            && !claim.needs_recovery(path)?
        {
            return Ok(());
        }
        if keep_records {
            clear_producers(path, open_run)
        } else {
            remove_run(path, open_run)
        }
    })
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
fn remove_run(path: &Path, open_run: OpenRun) -> io::Result<()> {
    clear_producers(path, open_run)?;
    cleanup::remove_run(path, open_run)?;
    claim::release(path)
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
    let ram_directory = |path: &Path| -> io::Result<()> {
        check_private(path)?;
        use rustix::fs::{Mode, OFlags, fstatfs, open};
        let fd = open(
            path,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        if fstatfs(&fd)?.f_type != 0x0102_1994 {
            return Err(io::Error::other(format!(
                "{} is not RAM-backed tmpfs",
                path.display()
            )));
        }
        Ok(())
    };
    ram_directory(path)?;
    let root = private(&path.join("fastgate"))?;
    ram_directory(&root)?;
    let scratch = private(&root.join("scratch"))?;
    ram_directory(&scratch)?;
    Ok(scratch)
}

fn try_sweep(path: &Path, warnings: &mut Vec<Diagnostic>, open_run: OpenRun) {
    if let Err(why) = sweep_existing(path, warnings, open_run) {
        warnings.push(warning(&format!(
            "scratch sweep at {}: {why}",
            path.display()
        )));
    }
}

fn sweep_existing(
    path: &Path,
    warnings: &mut Vec<Diagnostic>,
    open_run: OpenRun,
) -> io::Result<()> {
    match check_private(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        other => other?,
    }
    sweep(&RootLock::take(path)?, warnings, open_run)
}

/// Sweeps the root `held` locks.
fn sweep(held: &RootLock, warnings: &mut Vec<Diagnostic>, open_run: OpenRun) -> io::Result<()> {
    let root = held.root.as_path();
    let mut kept = Kept::default();
    let swept = sweep_into(root, held, &mut kept, open_run);
    warnings.extend(kept.report(root));
    swept
}

fn sweep_into(root: &Path, held: &RootLock, kept: &mut Kept, open_run: OpenRun) -> io::Result<()> {
    held.covers(root)?;
    let boot = BootId::current();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        let marker = entry.file_name();
        let Some(name) = marker
            .to_str()
            .and_then(|name| name.strip_prefix(claim::PREFIX))
        else {
            continue;
        };
        let path = root.join(name);
        if path.parent() != Some(root) {
            continue;
        }
        let result = (|| {
            if let Some(claim) = claim::Claim::read(&path)?
                && claim.needs_recovery(&path)?
            {
                retire_claim(&path, &boot, kept, open_run)?;
            }
            Ok(())
        })();
        if let Err(why) = result {
            kept.not_retired(&path, &entry.path(), &why);
        }
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if claim::is_placing(&entry.file_name()) {
            claim::retire_placing(&entry.path(), held, kept);
            continue;
        }
        if let Err(why) = sweep_legacy(&entry, &boot, kept, open_run) {
            kept.not_retired(&entry.path(), &entry.path(), &why);
        }
    }
    Ok(())
}

fn sweep_legacy(
    entry: &std::fs::DirEntry,
    boot: &io::Result<BootId>,
    kept: &mut Kept,
    open_run: OpenRun,
) -> io::Result<()> {
    if !entry.file_type()?.is_dir() {
        return Ok(());
    }
    sweep_run(&entry.path(), boot, kept, open_run)
}

fn sweep_run(
    path: &Path,
    boot: &io::Result<BootId>,
    kept: &mut Kept,
    open_run: OpenRun,
) -> io::Result<()> {
    match claim::marker(path)?.symlink_metadata() {
        Ok(_) => return Ok(()), // An external claim is always authoritative.
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if !claimed(path) {
        kept.unclaimed(path);
        return Ok(());
    }
    retire_claim(path, boot, kept, open_run)
}

fn retire_claim(
    path: &Path,
    boot: &io::Result<BootId>,
    kept: &mut Kept,
    open_run: OpenRun,
) -> io::Result<()> {
    match lock(&path.join(LOCK), FlockArg::LockExclusiveNonblock) {
        Ok(_lock) => match recover(path, boot) {
            Ok(Recovered::Complete) => remove_run(path, open_run),
            Ok(Recovered::Keep(faults)) => {
                for (record, why) in &faults {
                    kept.not_retired(path, record, why);
                }
                clear_producers(path, open_run)
            }
            Err(why) => {
                kept.not_retired(path, path, &why);
                clear_producers(path, open_run)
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

fn lock(path: &Path, how: FlockArg) -> io::Result<Flock<File>> {
    Flock::lock(lock_file(path)?, how).map_err(|(_, e)| e.into())
}

fn lock_file(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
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
mod sweep_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use rustix::fd::OwnedFd;
    use rustix::io::Errno;
    use std::ffi::OsStr;

    #[test]
    fn missing_openat2_refuses_the_run_before_it_has_scratch() {
        let home = tempfile::tempdir_in("/dev/shm").expect("tmpfs home");
        let runtime = private(&home.path().join("runtime")).expect("fixture runtime");
        let fallback = private(&home.path().join("scratch")).expect("fallback scratch");
        let stale = private(&fallback.join("previous-claim")).expect("previous run");
        std::fs::write(stale.join(CLAIM), "").expect("previous claim");
        let run = "no-openat2";
        let root = runtime.join("fastgate/scratch");
        let mut warnings = Vec::new();
        let result =
            Scratch::start_with_open(home.path(), &runtime, run, &mut warnings, |parent, name| {
                if name == "." {
                    return Err(Errno::NOSYS);
                }
                open_run(parent, name)
            });
        let Err(fault) = result else {
            panic!("scratch was admitted without openat2");
        };
        assert!(!stale.exists(), "recovery must precede admission");
        assert!(
            root.join(ROOT_LOCK).is_file(),
            "the sweep used a different runtime"
        );
        assert_missing_openat2(&fault);
        assert!(!root.join(run).exists());
    }

    #[test]
    fn no_openat2_keeps_the_old_claim_for_retry_and_refuses_a_new_claim() {
        let home = tempfile::tempdir_in("/dev/shm").expect("tmpfs home");
        let runtime = private(&home.path().join("runtime")).expect("fixture runtime");
        let root = runtime_root(&runtime).expect("fixture scratch root");
        let stale = private(&root.join("old-claim")).expect("old run");
        std::fs::write(stale.join(CLAIM), "").expect("old claim");
        let raw = private(&stale.join("producer-old"))
            .expect("old producer")
            .join("junit.xml");
        std::fs::write(&raw, "old output").expect("old output");
        let new_run = "new-claim";
        let mut warnings = Vec::new();
        let unavailable = |_: &OwnedFd, _: &OsStr| Err(Errno::NOSYS);
        let Err(fault) =
            Scratch::start_with_open(home.path(), &runtime, new_run, &mut warnings, unavailable)
        else {
            panic!("scratch was admitted without openat2");
        };
        assert_missing_openat2(&fault);
        let unavailable = io::Error::from(Errno::NOSYS).to_string();
        assert!(warnings.iter().any(|warning| {
            warning.cause.contains("run `old-claim`") && warning.cause.contains(&unavailable)
        }));
        assert!(claimed(&stale), "the failed sweep lost the old claim");
        assert!(
            raw.is_file(),
            "the failed sweep unexpectedly opened the old run"
        );
        assert!(
            !root.join(new_run).exists(),
            "admission made a new run folder"
        );

        let retry =
            Scratch::start_with_open(home.path(), &runtime, new_run, &mut warnings, open_run)
                .expect("admit once openat2 is available");
        assert!(
            !stale.exists(),
            "the later sweep did not retire the old claim"
        );
        assert!(claimed(&retry.path));
    }

    fn assert_missing_openat2(fault: &Diagnostic) {
        assert_eq!(fault.exit_code(), 3);
        assert!(fault.cause.contains("openat2 cleanup probe failed"));
        assert!(
            fault
                .cause
                .contains(&std::io::Error::from(Errno::NOSYS).to_string())
        );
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
            remove_run(path, open_run)
        })
        .expect("retire run");
        assert!(!run.exists());
        let _sweeper = lock(&root.join(ROOT_LOCK), FlockArg::LockExclusiveNonblock)
            .expect("sweep can start once retirement ends");
    }
    #[test]
    fn the_sweep_finishes_scratch_creation_and_removal_with_an_external_claim() {
        let root = tempfile::tempdir_in("/dev/shm").expect("root");
        let held = RootLock::take(root.path()).expect("root lock");
        let run = root.path().join("interrupted");
        claim::Claim::reserve(&run, &held).expect("reserve before mkdir");
        let marker = claim::marker(&run).expect("marker");
        assert!(marker.is_file() && !run.exists());
        private(&run).expect("mkdir before binding");
        sweep(&held, &mut Vec::new(), open_run).expect("repair startup");
        assert!(!run.exists() && !marker.exists());

        let mut claim = claim::Claim::reserve(&run, &held).expect("reserve again");
        private(&run).expect("mkdir");
        claim.bind(&run, &held).expect("bind");
        std::fs::remove_dir(&run).expect("interrupted after rmdir");
        assert!(marker.is_file());
        sweep(&held, &mut Vec::new(), open_run).expect("repair retirement");
        assert!(!marker.exists());
    }
}
