//! Fresh evidence for a caller that confirms and removes a retired producer's scratch outputs.

use fastgate_tree::DirectoryIdentity;
use std::{ffi::OsString, fmt, path::PathBuf};

/// A name that the completed stable scratch replay still owns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScratchOutput {
    /// The name relative to the authenticated scratch root, never the root itself.
    pub path: PathBuf,
    pub kind: ScratchOutputKind,
}

/// The proved kind of a retained output, with the exact text of a symlink.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScratchOutputKind {
    File,
    Directory,
    Symlink(OsString),
}

#[derive(Clone)]
pub(crate) struct ScratchOutputs {
    pub(crate) root: DirectoryIdentity,
    pub(crate) entries: Vec<ScratchOutput>,
}

impl fmt::Debug for ScratchOutputs {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ScratchOutputs")
            .field("entry_count", &self.entries.len())
            .finish_non_exhaustive()
    }
}
