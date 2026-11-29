//! The working files of one producer live outside the retained run artifacts.

use super::{Folder, Scratch};
use crate::process::Launcher;
use fast_gate_diag::{Diagnostic, codes::run as code};
use tempfile::TempDir;

pub struct Producer<'a> {
    temp: Option<TempDir>,
    pub folder: Folder,
    launcher: &'a Launcher,
}

impl<'a> Producer<'a> {
    pub fn create(scratch: &Scratch, launcher: &'a Launcher) -> fast_gate_diag::Result<Self> {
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
    Box::new(Diagnostic::error(
        &code::CANNOT_START,
        format!("a private producer directory could not be prepared or removed: {why}"),
    ))
}
