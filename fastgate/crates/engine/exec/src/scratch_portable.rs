//! Per-run, on-disk scratch for portable workers.

use crate::process::owned;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::{
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use tempfile::{Builder, TempDir};

/// The start of every run's scratch folder name.
const PREFIX: &str = "fastgate-run-";

#[derive(Debug)]
pub struct Scratch {
    folder: Option<TempDir>,
    shared: PathBuf,
    retained: AtomicBool,
}

impl Scratch {
    pub fn start(
        home: &Path,
        _run: &str,
        _warnings: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Self> {
        let parent = scratch_parent().map_err(cannot)?;
        let folder = Builder::new()
            .prefix(PREFIX)
            .tempdir_in(parent)
            .map_err(cannot)?;
        let scratch = Self {
            folder: Some(folder),
            shared: home.join("portable-shared-outputs.lock"),
            retained: AtomicBool::new(false),
        };
        fs::create_dir(scratch.staging()).map_err(cannot)?;
        Ok(scratch)
    }

    pub fn path(&self) -> &Path {
        self.folder.as_ref().expect("live scratch").path()
    }

    pub fn staging(&self) -> PathBuf {
        self.path().join("producer-stage")
    }

    pub fn producer(&self) -> io::Result<TempDir> {
        Builder::new().prefix("producer-").tempdir_in(self.path())
    }

    pub fn retain_for_recovery(&self) {
        self.retained.store(true, Ordering::Relaxed);
    }

    /// Portable scratch from an interrupted run has no process-tree retirement proof.
    pub fn sweep_only(_warnings: &mut Vec<Diagnostic>) {}

    /// Keep exclusive shared-output ownership on interruption until an operator can verify it.
    pub fn lock_shared_outputs(&self) -> fastgate_diag::Result<SharedOutputLock> {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&self.shared)
            .map_err(|why| {
                cannot(io::Error::other(format!(
                    "shared step outputs could not be locked at {}: {why}",
                    self.shared.display()
                )))
            })?;
        Ok(SharedOutputLock {
            path: self.shared.clone(),
            file: Some(file),
        })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let Some(folder) = self.folder.take() else {
            return;
        };
        if self.retained.load(Ordering::Relaxed) || owned::launches_blocked() {
            eprintln!(
                "fastgate: kept unretired scratch at {}",
                folder.keep().display()
            );
        } else if let Err(why) = folder.close() {
            eprintln!("fastgate: private scratch could not be cleaned: {why}");
        }
    }
}

pub struct SharedOutputLock {
    path: PathBuf,
    file: Option<File>,
}

impl Drop for SharedOutputLock {
    fn drop(&mut self) {
        drop(self.file.take());
        if !owned::launches_blocked()
            && !owned::stopping()
            && let Err(why) = fs::remove_file(&self.path)
        {
            eprintln!("fastgate: shared output claim could not be released: {why}");
        }
    }
}

fn cannot(why: io::Error) -> Box<Diagnostic> {
    Diagnostic::error(&code::CANNOT_START, format!("private scratch: {why}")).into()
}

/// This account's run folders in the temporary folder, which a run that did not end cleanly left.
/// A run's folder goes when the run ends.
pub fn account_folders() -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(scratch_parent()?)? {
        let entry = entry?;
        let named = entry
            .file_name()
            .to_str()
            .is_some_and(|n| n.starts_with(PREFIX));
        if named && entry.file_type()?.is_dir() && own(&entry.metadata()?) {
            found.push(entry.path());
        }
    }
    Ok(found)
}

#[cfg(unix)]
fn own(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == rustix::process::geteuid().as_raw()
}

/// The temporary folder on Windows is the account's own.
#[cfg(windows)]
fn own(_: &fs::Metadata) -> bool {
    true
}

/// The folder run scratch is made in: the system's temporary folder.
#[cfg(not(any(test, feature = "test-scratch")))]
fn scratch_parent() -> io::Result<PathBuf> {
    Ok(std::env::temp_dir())
}

/// In a test build, the fixture's runtime folder from `FG_TEST_RUNTIME`, so no test writes the
/// account's scratch. A test build without a fixture folder fails instead.
#[cfg(any(test, feature = "test-scratch"))]
fn scratch_parent() -> io::Result<PathBuf> {
    let runtime = std::env::var_os("FG_TEST_RUNTIME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| {
            io::Error::other(
                "a test build needs FG_TEST_RUNTIME, an absolute fixture runtime folder, so it \
                 never touches the account's scratch",
            )
        })?;
    fs::create_dir_all(&runtime)?;
    Ok(runtime)
}
