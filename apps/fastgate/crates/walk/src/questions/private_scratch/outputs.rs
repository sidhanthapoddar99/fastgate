//! The replay's final owned names. The cleanup caller must still verify the exact disk tree.

use super::{Made, Scratch};
use crate::walked::{ScratchOutput, ScratchOutputKind, ScratchOutputs};
use fastgate_tree::DirectoryIdentity;

const MAX_ENTRIES: usize = 4096;
const MAX_PATH_BYTES: usize = 1024 * 1024;

impl Scratch<'_> {
    pub(super) fn remaining(&self, root: DirectoryIdentity) -> Option<ScratchOutputs> {
        let mut entries = Vec::new();
        let mut bytes = 0_usize;
        for (path, node) in &self.nodes {
            let Some(made) = &node.made else {
                continue;
            };
            let relative = path.strip_prefix(self.root).ok()?;
            if relative.as_os_str().is_empty() {
                continue;
            }
            let target_bytes = match made {
                Made::Symlink(target) => target.as_os_str().len(),
                _ => 0,
            };
            bytes = bytes
                .checked_add(relative.as_os_str().len())?
                .checked_add(target_bytes)?;
            if entries.len() == MAX_ENTRIES || bytes > MAX_PATH_BYTES {
                return None;
            }
            let kind = match made {
                Made::File(_) => ScratchOutputKind::File,
                Made::Directory => ScratchOutputKind::Directory,
                Made::Symlink(target) => ScratchOutputKind::Symlink(target.as_os_str().to_owned()),
            };
            entries.push(ScratchOutput {
                path: relative.to_owned(),
                kind,
            });
        }
        Some(ScratchOutputs { root, entries })
    }
}
