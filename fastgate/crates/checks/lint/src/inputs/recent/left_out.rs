//! Project rules apply to entries found by listing a folder. Direct inputs and the targets
//! of links still have to be scanned.

use fastgate_workspace::config::FastIgnore;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct LeftOut {
    root: PathBuf,
    rules: FastIgnore,
}

impl LeftOut {
    pub fn new(root: &Path, rules: FastIgnore) -> io::Result<Self> {
        let root = fastgate_base::path::canonical(root)?;
        Ok(Self { root, rules })
    }

    pub(super) fn leaves_out(&self, path: &Path, is_dir: bool) -> bool {
        !self.rules.is_empty()
            && path
                .strip_prefix(&self.root)
                .is_ok_and(|relative| self.rules.skips(relative, is_dir))
    }
}
