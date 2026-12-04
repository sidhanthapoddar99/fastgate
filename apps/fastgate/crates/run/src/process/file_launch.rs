//! The target's common log and the retirement check shared by its file launches.

use super::{GRACE, Launcher, Retire, owned, retire, scope, tree};
use crate::folder::Folder;
use fastgate_diag::{Diagnostic, codes::run as code};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) struct FileLog {
    file: Arc<Mutex<File>>,
    path: PathBuf,
}

impl FileLog {
    pub(crate) fn create(folder: &Folder, name: &str) -> fastgate_diag::Result<Self> {
        let file = folder
            .new_file(name)
            .map_err(|why| Diagnostic::error(&code::CANNOT_START, why))?;
        Ok(Self {
            file: Arc::new(Mutex::new(file)),
            path: folder.path().join(name),
        })
    }

    pub(crate) fn launch(
        &self,
        cwd: &Path,
        wrap: &[String],
        env: &BTreeMap<String, String>,
        folder: &Folder,
        slice: Option<scope::Slice>,
    ) -> Launcher {
        let mut launcher =
            Launcher::with_shared_log(cwd, wrap, env, self.path.clone(), self.file.clone(), slice);
        launcher.file_markers = Some(folder.path().join("case"));
        launcher
    }
}

/// Called only after every file launcher has joined and reaped its own child.
pub(crate) fn finish_case_group() -> (Retire, Option<String>) {
    if owned::children().is_empty() && tree::no_children() == Ok(true) {
        return (Retire::Clean, None);
    }
    let (retired, why) = retire::tree(GRACE, || {});
    if retired == Retire::Unknown || !owned::children().is_empty() {
        owned::block_launches();
        return (Retire::Unknown, why);
    }
    (retired, why)
}
