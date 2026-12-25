//! What the texts of a test tool's settings name, kept for the lifetime of a run. The look that
//! confirms a pass finds the same texts, so it reads none of them again.

use crate::language::Language;
use fastgate_base::sync::lock;
use fastgate_cache::files::{Files, Kind};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

type Places = Arc<BTreeSet<PathBuf>>;

/// By the tool, its folder, and the path and the content of each of its settings.
#[derive(Default)]
pub(in crate::verdict_cache) struct Texts(Mutex<BTreeMap<[u8; 32], Arc<OnceLock<Places>>>>);

/// The settings of one tool, whose paths are from the checkout's top.
pub(in crate::verdict_cache) struct Own<'a> {
    pub(super) language: &'a dyn Language,
    pub(super) tool: &'static str,
    /// The folder where the tool starts, from the checkout's top.
    pub(super) cwd: &'a Path,
    pub(super) settings: &'a [String],
}

impl Own<'_> {
    /// Reads the texts, and gives what they name.
    pub(super) fn read(&self, top: &Path) -> Places {
        let settings = self.settings.iter().map(|path| top.join(path)).collect();
        Arc::new(self.language.named_in(&settings, &top.join(self.cwd)))
    }

    /// `None` when `files` does not know the content of each one.
    fn key(&self, files: &Files) -> Option<[u8; 32]> {
        let mut hash = Sha256::new_with_prefix(b"fastgate-settings-texts\0");
        let mut feed = |part: &[u8]| {
            hash.update((part.len() as u64).to_le_bytes());
            hash.update(part);
        };
        feed(self.tool.as_bytes());
        feed(self.cwd.as_os_str().as_encoded_bytes());
        for path in self.settings {
            let state = files.file(Path::new(path))?;
            if state.kind != Kind::File {
                return None;
            }
            feed(path.as_bytes());
            feed(&state.digest);
        }
        Some(hash.finalize().into())
    }
}

impl Texts {
    pub(super) fn of(&self, files: &Files, own: &Own<'_>) -> Places {
        let Some(key) = own.key(files) else {
            return own.read(files.root());
        };
        let cell = Arc::clone(lock(&self.0).entry(key).or_default());
        Arc::clone(cell.get_or_init(|| own.read(files.root())))
    }
}

#[cfg(test)]
mod tests;
