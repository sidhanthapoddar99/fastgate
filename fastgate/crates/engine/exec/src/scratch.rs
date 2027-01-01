//! A producer's raw files are private and live only under a locked run scratch directory.

use fastgate_diag::{Diagnostic, codes::run as code};
use std::fs::OpenOptions;
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

mod claim;
mod cleanup;
mod kept;
mod lock;
mod place;
mod recovery;
mod runtime;
mod shared;
use cleanup::{OpenRun, clear_producers, open_run};
use kept::Kept;
use lock::{ROOT_LOCK, RootLock, lock, lock_file};
use recovery::{BootId, Recovered, recover};
use runtime::{Places, capture_temp, check_private, private, tools_folder};
pub use shared::SharedOutputLock;

const CLAIM: &str = ".fastgate-claim";
const LOCK: &str = ".lock";
// The producer prefix puts shared inputs under the same secure cleanup and recovery walk.
const STAGING: &str = "producer-stage";

/// A test's temporary queue can also be the base of its scratch. Create it private even
/// when the shell allows the group to write to new folders.
#[cfg(feature = "test-scratch")]
pub fn fixture_runtime() -> tempfile::TempDir {
    use std::os::unix::fs::PermissionsExt;

    tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in("/dev/shm")
        .expect("private tmpfs fixture runtime")
}

#[derive(Debug)]
pub struct Scratch {
    path: PathBuf,
    _lock: lock::ScratchLock,
    retain: AtomicBool,
    borrower: std::sync::OnceLock<Result<(), String>>,
}

impl Scratch {
    /// Sweeps and claims an exclusive run folder in the account's folder in RAM. The home is not
    /// used here; it is in the signature because the portable backend keeps its shared-output lock
    /// there.
    pub fn start(
        _home: &Path,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Self> {
        let places = Places::here().map_err(cannot)?;
        let scratch = Self::start_with_open(&places, run, warnings, open_run)?;
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(scratch.staging())
            .map_err(cannot)?;
        crate::process::owned::own_scratch(&scratch.path);
        Ok(scratch)
    }

    pub(crate) fn for_capture(run: &str) -> fastgate_diag::Result<Self> {
        let fallback = capture_temp().map_err(cannot)?.join(tools_folder());
        private(&fallback).map_err(cannot)?;
        let mut warnings = Vec::new();
        let fallback = fallback.join("scratch");
        let places = Places::here().map_err(cannot)?;
        let root = match places.root() {
            Ok(root) => root,
            Err(_) => private(&fallback).map_err(cannot)?,
        };
        for other in places.roots().chain([fallback]).filter(|r| *r != root) {
            try_sweep(&other, &mut warnings, open_run);
        }
        let scratch = Self::start_claim(root, run, &mut warnings, open_run)?;
        crate::process::owned::track_capture(scratch.path());
        Ok(scratch)
    }

    /// The private directory that the commands of a run share.
    pub fn staging(&self) -> PathBuf {
        self.path.join(STAGING)
    }

    fn start_with_open(
        places: &Places,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
        open_run: OpenRun,
    ) -> fastgate_diag::Result<Self> {
        let root = places.root().map_err(cannot)?;
        for other in places.roots().filter(|other| *other != root) {
            try_sweep(&other, warnings, open_run);
        }
        Self::start_claim(root, run, warnings, open_run)
    }

    fn start_claim(
        root: PathBuf,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
        open_run: OpenRun,
    ) -> fastgate_diag::Result<Self> {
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
        let lock = lock(&path.join(LOCK), lock::LockWait::Block).map_err(cannot)?;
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
            borrower: Default::default(),
        })
    }

    #[cfg(test)]
    pub(crate) fn for_test(root: &Path, run: &str) -> Self {
        Self::start_claim(root.to_path_buf(), run, &mut Vec::new(), open_run)
            .expect("private scratch")
    }

    /// An empty run can clean stale scratch without claiming a new producer directory.
    pub fn sweep_only(diagnostics: &mut Vec<Diagnostic>) {
        match Places::here() {
            Ok(places) => {
                for root in places.roots() {
                    try_sweep(&root, diagnostics, open_run);
                }
            }
            Err(why) => diagnostics.push(warning(&format!("scratch sweep: {why}"))),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The folder, when it is in memory. A capture's folder can lie on a disk.
    pub fn memory(&self) -> Option<&Path> {
        runtime::in_memory(&self.path)
            .is_ok()
            .then_some(self.path.as_path())
    }

    pub fn record_slice(
        &self,
        claim: &crate::isolation::systemd::scope::SliceClaim,
    ) -> fastgate_diag::Result<()> {
        let bytes = serde_json::to_vec(claim).map_err(|e| cannot(e.into()))?;
        record(&self.path, "scope", &bytes).map_err(cannot)
    }

    pub fn retain_for_recovery(&self) {
        self.retain.store(true, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn retained(&self) -> bool {
        self.retain.load(Ordering::Relaxed)
    }

    /// The files of a resource as an older fastgate kept them. They belonged to the run and could
    /// also be in use by a separate capture, and a sweep still meets them.
    #[cfg(test)]
    pub(crate) fn resource(&self, capture: &Scratch) -> io::Result<tempfile::TempDir> {
        let name = capture
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| name.starts_with("tool_") && !name.contains('.'))
            .ok_or_else(|| io::Error::other("invalid resource capture"))?;
        if capture.path.parent() != self.path.parent() {
            return Err(io::Error::other(
                "resource capture outside the run scratch root",
            ));
        }
        tempfile::Builder::new()
            .prefix(&format!("resource-{name}."))
            .tempdir_in(&self.path)
    }

    /// Records that this run's work is in the unit at `dir`, which another process owns, so its
    /// private files stay until that unit is empty. Only the first unit is recorded. A run records
    /// its lease's slice before any work, and that holds every unit a later call could name.
    pub(crate) fn borrow_unit(&self, dir: &Path) -> Result<(), String> {
        let bytes = dir.as_os_str().as_encoded_bytes();
        let recorded = self.borrower.get_or_init(|| {
            record(self.path(), "native-borrower", bytes).map_err(|why| why.to_string())
        });
        recorded.clone()
    }

    pub fn producer(&self) -> io::Result<tempfile::TempDir> {
        tempfile::Builder::new()
            .prefix("producer-")
            .tempdir_in(&self.path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(e) = clean_owned(&self.path, self.retain.load(Ordering::Relaxed)) {
            eprintln!("fastgate: private scratch could not be cleaned: {e}");
        }
        crate::process::owned::forget_capture(&self.path);
    }
}

/// This account's scratch folders: the `fastgate` folder in the runtime folder, there or not, the
/// one on the memory disk where a run made it, and the capture fallback in the temporary folder. A
/// test build names its fixture's instead.
pub fn account_folders() -> io::Result<Vec<PathBuf>> {
    let places = Places::here()?;
    let scratch = places.roots();
    let mut folders: Vec<PathBuf> = scratch
        .filter_map(|root| root.parent().map(Path::to_path_buf))
        .collect();
    folders.push(capture_temp()?.join(tools_folder()));
    Ok(folders)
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
    let _serial = match lock(&root.join(ROOT_LOCK), lock::LockWait::Block) {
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
    // The resource directories in a run can depend on capture claims.
    // Visit those claims first, regardless of directory iteration order.
    let mut runs = Vec::new();
    let mut visit = |path: PathBuf, marker: PathBuf| {
        let result = (|| {
            if let Some(claim) = claim::Claim::read(&path)?
                && claim.needs_recovery(&path)?
            {
                retire_claim(&path, &boot, kept, open_run)?;
            }
            Ok(())
        })();
        if let Err(why) = result {
            kept.not_retired(&path, &marker, &why);
        }
    };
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
        if name.starts_with("tool_") {
            visit(path, entry.path());
        } else {
            runs.push((path, entry.path()));
        }
    }
    for (path, marker) in runs {
        visit(path, marker);
    }
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if place::is_placing(&entry.file_name()) {
            place::retire_placing(&entry.path(), held, kept);
            continue;
        }
        if let Err(why) = note_unclaimed(&entry, kept) {
            kept.not_retired(&entry.path(), &entry.path(), &why);
        }
    }
    Ok(())
}

/// A folder with no claim marker beside it is no run of this fastgate, so it is told and left
/// alone. One with a marker is the first pass's to retire.
fn note_unclaimed(entry: &std::fs::DirEntry, kept: &mut Kept) -> io::Result<()> {
    if !entry.file_type()?.is_dir() {
        return Ok(());
    }
    let path = entry.path();
    match claim::marker(&path)?.symlink_metadata() {
        Ok(_) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            kept.unclaimed(&path);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn retire_claim(
    path: &Path,
    boot: &io::Result<BootId>,
    kept: &mut Kept,
    open_run: OpenRun,
) -> io::Result<()> {
    match lock(&path.join(LOCK), lock::LockWait::Try) {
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
#[cfg(test)]
fn claimed(path: &Path) -> bool {
    path.join(CLAIM)
        .symlink_metadata()
        .is_ok_and(|meta| meta.is_file())
}

fn warning(why: &str) -> Diagnostic {
    Diagnostic::warning(&code::CANNOT_START, why).about("the scratch folders of ended runs")
}

fn cannot(why: io::Error) -> Box<Diagnostic> {
    Diagnostic::error(
        &code::CANNOT_START,
        format!("private scratch could not be prepared: {why}"),
    )
    .boxed()
}

/// A run folder `run` in `root` as a run of this fastgate leaves it: its claim marker bound to the
/// folder, and its own claim inside.
#[cfg(test)]
fn claimed_run(root: &Path, run: &str) -> PathBuf {
    let held = RootLock::take(root).expect("root lock");
    let path = root.join(run);
    let mut claim = claim::Claim::reserve(&path, &held).expect("reserve the claim");
    private(&path).expect("run folder");
    claim.bind(&path, &held).expect("bind the claim");
    std::fs::write(path.join(CLAIM), "").expect("claim");
    path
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
        let root = Places::only(&runtime).root().expect("fixture scratch root");
        let stale = claimed_run(&root, "previous-claim");
        let run = "no-openat2";
        let mut warnings = Vec::new();
        let result = Scratch::start_with_open(
            &Places::only(&runtime),
            run,
            &mut warnings,
            |parent, name| {
                if name == "." {
                    return Err(Errno::NOSYS);
                }
                open_run(parent, name)
            },
        );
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
        let root = Places::only(&runtime).root().expect("fixture scratch root");
        let stale = claimed_run(&root, "old-claim");
        let raw = private(&stale.join("producer-old"))
            .expect("old producer")
            .join("junit.xml");
        std::fs::write(&raw, "old output").expect("old output");
        let new_run = "new-claim";
        let mut warnings = Vec::new();
        let unavailable = |_: &OwnedFd, _: &OsStr| Err(Errno::NOSYS);
        let Err(fault) =
            Scratch::start_with_open(&Places::only(&runtime), new_run, &mut warnings, unavailable)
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
            Scratch::start_with_open(&Places::only(&runtime), new_run, &mut warnings, open_run)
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
        let _owner = lock(&lock_name, lock::LockWait::Block).expect("owner lock");
        with_root_lock(&run, |path| {
            std::fs::remove_file(&lock_name)?;
            match lock(&root.join(ROOT_LOCK), lock::LockWait::Try) {
                Err(why) if why.kind() == io::ErrorKind::WouldBlock => {}
                _ => panic!("sweep could enter a half-removed run"),
            }
            remove_run(path, open_run)
        })
        .expect("retire run");
        assert!(!run.exists());
        let _sweeper = lock(&root.join(ROOT_LOCK), lock::LockWait::Try)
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
