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

#[derive(Debug)]
pub struct Scratch {
    folder: Option<TempDir>,
    shared: PathBuf,
    retained: AtomicBool,
}

impl Scratch {
    pub fn start(
        home: &Path,
        run: &str,
        warnings: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Self> {
        Self::start_in(home, &std::env::temp_dir(), run, warnings)
    }

    /// Create run scratch beneath a directory already owned by the outer supervisor.
    pub fn start_in(
        home: &Path,
        parent: &Path,
        _run: &str,
        _warnings: &mut Vec<Diagnostic>,
    ) -> fastgate_diag::Result<Self> {
        let folder = Builder::new()
            .prefix("fastgate-run-")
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
    pub fn sweep_only(_home: &Path, _warnings: &mut Vec<Diagnostic>) {}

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
