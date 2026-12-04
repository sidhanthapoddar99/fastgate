//! The working files of one producer live outside the retained run artifacts.

use super::{Folder, Scratch};
use crate::process::Launcher;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::path::PathBuf;
use tempfile::TempDir;

pub struct Producer<'a> {
    temp: Option<TempDir>,
    pub folder: Folder,
    launcher: &'a Launcher,
}

impl<'a> Producer<'a> {
    pub fn create(scratch: &Scratch, launcher: &'a Launcher) -> fastgate_diag::Result<Self> {
        let temp = scratch.producer().map_err(|e| fault(&e.to_string()))?;
        match Folder::claim(&temp.path().join("work")) {
            Ok(folder) => Ok(Self {
                temp: Some(temp),
                folder,
                launcher,
            }),
            Err(why) => {
                if let Err(e) = temp.close() {
                    launcher.fault(*fault(&e.to_string()));
                }
                Err(fault(&why))
            }
        }
    }

    /// The run scratch still owns these raw files until the verified coordinator credits them.
    pub(crate) fn defer_cleanup(&mut self) {
        if let Some(temp) = self.temp.take() {
            let _ = temp.keep();
        }
    }

    /// Capture the exact absent report name while this producer still holds its empty directory.
    pub(crate) fn trace_report(&self, scratch: &Scratch, name: &str) -> Option<PathBuf> {
        if !self.launcher.records_questions() {
            return None;
        }
        let root = scratch.path().canonicalize().ok()?;
        let folder = self.folder.path().canonicalize().ok()?;
        if folder != self.folder.path() || folder == root || !folder.starts_with(root) {
            return None;
        }
        matches!(self.folder.read_bounded(name, 0), Ok(None)).then(|| folder.join(name))
    }
}

impl Drop for Producer<'_> {
    fn drop(&mut self) {
        if let Some(temp) = self.temp.take()
            && let Err(e) = temp.close()
        {
            self.launcher.fault(*fault(&e.to_string()));
        }
    }
}

fn fault(why: &str) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("a private producer directory could not be prepared or removed: {why}"),
    ))
}
