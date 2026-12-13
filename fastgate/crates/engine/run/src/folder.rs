//! The working files of one producer live outside the retained run artifacts, in a folder of its
//! own.

use crate::process::Launcher;
use fastgate_base::fs::claimed::Claimed as Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_exec::scratch::Scratch;
use tempfile::TempDir;

pub(crate) struct Producer<'a> {
    temp: Option<TempDir>,
    pub(crate) folder: Folder,
    launcher: &'a Launcher,
}

impl<'a> Producer<'a> {
    pub(crate) fn create(scratch: &Scratch, launcher: &'a Launcher) -> fastgate_diag::Result<Self> {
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
    Diagnostic::error(
        &code::CANNOT_START,
        format!("a private producer directory could not be prepared or removed: {why}"),
    )
    .boxed()
}

#[cfg(test)]
mod tests;
